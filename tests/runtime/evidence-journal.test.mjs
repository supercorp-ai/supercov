import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import test from 'node:test';
import { attemptEvents, writtenEvents } from './fixtures/attempt-events.mjs';

const reporter = new URL('../../runtime/javascript/vitestReporter.mjs', import.meta.url).href;
const atomic = new URL('../../runtime/javascript/atomic.cjs', import.meta.url).href;

function records(directory) {
  return fs.readdirSync(directory).flatMap((file) => {
    assert.match(file, /\.mcdc\.jsonl$/);
    const text = fs.readFileSync(path.join(directory, file), 'utf8');
    assert.ok(text.endsWith('\n'), `${file} ends with a complete line`);
    return text.trimEnd().split('\n').map((line) => JSON.parse(line));
  });
}

for (const durable of [false, true]) {
  test(`test outcomes append to one journal per writer (durable=${durable})`, () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-evidence-journal-'));
    try {
      const result = spawnSync(process.execPath, ['--input-type=module', '-e', `
        import fs from 'node:fs';
        import { syncBuiltinESMExports } from 'node:module';
        let syncs = 0;
        const original = fs.fsyncSync;
        fs.fsyncSync = (...args) => { syncs++; return original(...args); };
        syncBuiltinESMExports();
        const Reporter = (await import(${JSON.stringify(reporter)})).default;
        const reporter = new Reporter();
        for (const [id, state, retry, fails] of [['a', 'failed', 0, false], ['a', 'passed', 1, false], ['b', 'skipped', 0, false], ['c', 'passed', 0, true]]) {
          reporter.onTestCaseResult({ id, fullName: id, name: id, module: { moduleId: process.cwd() + '/a.test.js' },
            project: { name: 'fixture' }, options: { fails }, result: () => ({ state }), diagnostic: () => ({ retryCount: retry }) });
        }
        console.log(JSON.stringify({ syncs }));
      `], { encoding: 'utf8', env: { ...process.env, SUPERCOV_EVIDENCE_DIR: directory, SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: durable ? '1' : '0' } });
      assert.equal(result.status, 0, result.stderr);
      assert.equal(fs.readdirSync(directory).length, 1, 'one journal, not a file per test');
      const rows = records(directory);
      assert.deepEqual(rows.filter((r) => r.testId === 'vitest:a').map((r) => [r.retry, r.status]), [[0, 'failed'], [1, 'passed']]);
      assert.equal(rows.find((r) => r.testId === 'vitest:b').status, 'skipped');
      // `it.fails` records the actual outcome with the expected one beside it.
      assert.equal(rows.find((r) => r.testId === 'vitest:c').expectedStatus, 'failed');
      const { syncs } = JSON.parse(result.stdout);
      assert.ok(durable ? syncs >= 4 : syncs === 0, `fsync calls: ${syncs}`);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
}

test('a journal another writer appended to is left to it', () => {
  // VMs restored from one snapshot share every token the process drew, and
  // can share the evidence directory. A writer that finds its journal grown by
  // someone else starts a new one rather than interleaving with it.
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-evidence-foreign-'));
  try {
    const result = spawnSync(process.execPath, ['--input-type=module', '-e', `
      import fs from 'node:fs';
      import { appendEvidenceRecord } from ${JSON.stringify(atomic)};
      appendEvidenceRecord(${JSON.stringify(directory)}, 'vitest-worker', { testId: 'one' });
      const [journal] = fs.readdirSync(${JSON.stringify(directory)});
      fs.appendFileSync(${JSON.stringify(directory)} + '/' + journal, JSON.stringify({ testId: 'clone' }) + '\\n');
      appendEvidenceRecord(${JSON.stringify(directory)}, 'vitest-worker', { testId: 'two' });
    `], { encoding: 'utf8', env: { ...process.env, SUPERCOV_EVIDENCE_DIR: directory } });
    assert.equal(result.status, 0, result.stderr);
    const journals = fs.readdirSync(directory);
    assert.equal(journals.length, 2);
    assert.deepEqual(records(directory).map((r) => r.testId).sort(), ['clone', 'one', 'two']);
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

test('completed journal records survive a killed writer', { skip: process.platform === 'win32' }, () => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-evidence-killed-'));
  try {
    const result = spawnSync(process.execPath, ['--input-type=module', '-e', `
      import { appendEvidenceRecord } from ${JSON.stringify(atomic)};
      for (let i = 0; i < 100; i++) appendEvidenceRecord(${JSON.stringify(directory)}, 'vitest-worker', { testId: i });
      process.kill(process.pid, 'SIGKILL');
    `], { encoding: 'utf8' });
    assert.equal(result.signal, 'SIGKILL');
    assert.deepEqual(records(directory).map((r) => r.testId), Array.from({ length: 100 }, (_, i) => i));
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

test('large event lists stay in one complete result between ordinary records', async t => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-large-journal-'));
  t.after(() => fs.rmSync(directory, { recursive: true, force: true }));
  const { appendEvidenceRecord } = await import(atomic);
  const server = Array.from({ length: 33001 }, (_, i) => ({
    type: 'hit', id: `hit "\nλ${i}`, phaseId: String(i % 14), scope: 'previous',
  }));
  const expected = [{ test: 'before' }, { test: 'large', server }, { test: 'after' }];
  for (const result of expected) appendEvidenceRecord(directory, 'node_test', result);
  assert.equal(fs.readdirSync(directory).length, 1);
  assert.deepEqual(records(directory), expected);
});

test('a large local attempt preserves every timestamp, phase and vector across blocks', async t => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-local-block-'));
  t.after(() => fs.rmSync(directory, { recursive: true, force: true }));
  const { appendEvidenceRecord } = await import(atomic);
  const scope = { attemptId: 'owner' };
  const probes = [
    { type: 'hit', id: 'hit "\nλ' },
    { type: 'logical', id: 'logical', outcome: 'RF' },
    { type: 'comparison', id: 'compare', outcome: 'lt' },
    { type: 'decision', id: 'choice', vector: { values: [null, true], outcome: true } },
    { type: 'decision', id: 'choice', vector: { values: [false, null], outcome: false } },
  ];
  const examples = probes.slice();
  for (let i = probes.length; i < 16400; i++) {
    const example = examples[i % examples.length];
    probes.push({ ...example, id: example.id + i });
  }
  // Fill the first block with distinct probes, then the second with
  // distinct phases of the same two probes. Both resume in the last block.
  const ids = Array.from({ length: 33001 }, (_, i) => i < probes.length ? i : i % 2);
  const events = ids.map((id, i) => ({
    ...probes[id], timestampMs: 100 + (Math.floor(i / 10) % 7),
    ...(i >= probes.length ? { phaseId: 'assertion ' + i }
      : i % 30 < 20 ? { phaseId: 'phase ' + (Math.floor(i / 5) % 5) } : {}), scope: 'previous',
  }));
  // A table's own probes: a number each, whose two lowest bits say so.
  const server = { scope, modules: [], probes, ids: ids.map((id) => 4 * id + 3),
    times: events.map(e => e.timestampMs), spans: events.flatMap((e, i) =>
      i === 0 || e.phaseId !== events[i - 1].phaseId ? [{ start: i, phaseId: e.phaseId }] : []) };
  appendEvidenceRecord(directory, 'node_test', { server });
  const shared = [{ type: 'inline-values', scope }, ...events];
  shared[17000] = { ...shared[17000], scope: { attemptId: 'peer' }, request: 3 };
  appendEvidenceRecord(directory, 'node_test', { server: shared });
  const [local, other] = records(directory);
  assert.deepEqual(other.server, shared);
  assert.deepEqual(local.server.scope, scope);
  assert.equal(local.server.blocks.length, 3);
  assert.equal(local.server.blocks[0].probes.length, 16384);
  assert.equal(local.server.blocks[1].phases.length, 16384);
  assert.equal(local.server.blocks[2].probes.length, 2);
  assert.ok(local.server.blocks[0].rows.some(([, , ids]) => ids.length > 1));
  assert.deepEqual(writtenEvents({ scope: 'previous', blocks: local.server.blocks }), events);
});

test('a small local attempt is one line of its journal, as tables', async t => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-small-attempt-'));
  t.after(() => fs.rmSync(directory, { recursive: true, force: true }));
  const { appendEvidenceRecord } = await import(atomic);
  const scope = { attemptId: 'owner' };
  const probes = [{ type: 'hit', id: 'hit "\nλ' }, { type: 'logical', id: 'logical', outcome: 'RF' }];
  // The module's first point between two probes of the table's own.
  const modules = [['module', 2, 1]];
  const server = { scope, modules, probes, ids: [7, 0, 3, 7], times: [5, 5, 5, 6], spans: [{ start: 0 }, { start: 3, phaseId: 'later' }] };
  const blocks = [{ modules, probes: [probes[1], probes[0]], phases: [null, 'later'], rows: [[0, 5, [3, 0, 7]], [1, 6, [3]]] }];
  appendEvidenceRecord(directory, 'node_test', { test: 'first', server });
  appendEvidenceRecord(directory, 'node_test', { server });
  appendEvidenceRecord(directory, 'node_test', { test: 'last', server: [] });
  // One journal: the size kept for it is what the lines took.
  assert.equal(fs.readdirSync(directory).length, 1);
  assert.deepEqual(records(directory), [
    { test: 'first', server: { scope, blocks } }, { server: { scope, blocks } }, { test: 'last', server: [] },
  ]);
});

test('large Node attempts match durable journals when an earlier assertion resumes', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-probe-table-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = process.env;
  process.env = { ...env, SUPERCOV_SERVER_EVIDENCE_ROOT: root, SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: '0' };
  t.after(() => { process.env = env; });
  const runtime = await import('../../runtime/javascript/runtime.mjs');
  const { runnerExecutionScope, readScopedServerEvidence, writeRunnerEvidence } = await import('../../runtime/javascript/runnerEvidence.cjs');
  const identity = { runner: 'node:test', name: 'many assertions' };
  const scope = runnerExecutionScope(identity);
  const observe = inline => {
    runtime.beginBufferedServerEvidence(scope);
    let time;
    const original = Date.now;
    try {
      Date.now = () => time;
      const visit = (phaseId, value) => runtime.withCoverageCarrier({ version: 1, scope, phaseId }, () => {
        for (let j = 0; j < 80; j++) runtime.coverageHit('p' + j);
        const frame = runtime.mcdcBegin('choice', 2);
        runtime.mcdcCondition(frame, 0, value);
        runtime.mcdcEnd(frame, value);
      });
      for (let i = 0; i < 250; i++) {
        time = 100 + i % 7;
        visit('phase' + i, true);
      }
      time = 93;
      visit('phase0', true);
      time = 92;
      visit('phase0', false);
      visit('phase1', true);
    } finally { Date.now = original; }
    return runtime.flushBufferedServerEvidence(scope, inline);
  };
  const result = path.join(root, 'results');
  writeRunnerEvidence(identity, 'passed', scope, result, [], observe(true));
  const [record] = records(result);
  assert.equal(record.server.blocks.length, 1);
  const local = writtenEvents(record.server);
  assert.equal(local.length, 250 * 81 + 1);
  // The next hit in the same phase is already recorded.
  assert.equal(local[0].timestampMs, 93);
  assert.equal(local[80].timestampMs, 93);
  assert.equal(local.at(-1).vector.outcome, false);
  assert.deepEqual(local, readScopedServerEvidence(scope, observe(false)).slice(1));
});

test('a returning assertion updates its original decisions even after adding a new vector', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-returning-phase-'));
  const env = process.env;
  process.env = { ...env, SUPERCOV_SERVER_EVIDENCE_ROOT: root, SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: '0' };
  t.after(() => {
    process.env = env;
    fs.rmSync(root, { recursive: true, force: true });
  });
  const runtime = await import('../../runtime/javascript/runtime.mjs');
  const { runnerExecutionScope } = await import('../../runtime/javascript/runnerEvidence.cjs');
  const scope = runnerExecutionScope({ runner: 'node:test', name: 'resumes' });
  runtime.beginBufferedServerEvidence(scope);
  const file = runtime.registerProbeV2({ key: 'resume', points: 0, decisionWidths: [2, 31] });
  const visit = (phaseId, time, value) => {
    Date.now = () => time;
    runtime.withCoverageCarrier({ version: 1, scope, phaseId }, () => {
      // A decision by its place in a module, and one by its own id, as one
      // too wide for a place to encode is.
      for (const [index, width] of file.decisionWidths.entries()) {
        runtime.mcdcEndV2(file, index, value ? 2 : 1, value);
        const frame = runtime.mcdcBegin('wide' + width, width);
        runtime.mcdcCondition(frame, 0, value);
        runtime.mcdcEnd(frame, value);
      }
    });
  };
  const original = Date.now;
  try {
    visit('first', 10, true);
    visit('second', 11, true);
    visit('first', 12, false);
    visit('second', 13, true);
    visit('first', 14, false);
    visit('third', 15, true);
    visit('first', 16, true);
  } finally { Date.now = original; }
  const events = attemptEvents(runtime.flushBufferedServerEvidence(scope, true));
  // By its place, a vector is recorded again only once another context has
  // recorded it: `second` and the second vector of `first` keep their times.
  assert.deepEqual(events, [
    ['first', 16, 16, true], ['second', 11, 13, true], ['first', 12, 14, false], ['third', 15, 15, true],
  ].flatMap(([phaseId, placed, named, outcome]) => [2, 31].flatMap((width, i) =>
    [['~dresume.' + i, placed], ['wide' + width, named]].map(([id, timestampMs]) => ({
      type: 'decision', id, timestampMs, phaseId, scope,
      vector: { outcome, values: [outcome, ...Array(width - 1).fill(null)] },
    })))));
});

// What each test of `work` records, once as its result's tables, as written
// too, and once as its journal's lines: all have to say the same. `work` names
// its modules by `how`, so that neither time has any the other registered.
async function recorded(t, name, work) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-numbered-'));
  const env = process.env;
  const now = Date.now;
  process.env = { ...env, SUPERCOV_SERVER_EVIDENCE_ROOT: root, SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: '0' };
  t.after(() => {
    Date.now = now;
    process.env = env;
    fs.rmSync(root, { recursive: true, force: true });
  });
  const runtime = await import('../../runtime/javascript/runtime.mjs');
  const { runnerExecutionScope, readScopedServerEvidence, writeRunnerEvidence } = await import('../../runtime/javascript/runnerEvidence.cjs');
  const observe = (inline) => {
    const identities = ['a', 'b'].map((test) => ({ runner: 'node:test', name: `${name} ${test} ${inline}` }));
    const scopes = identities.map(runnerExecutionScope);
    for (const scope of scopes) runtime.beginBufferedServerEvidence(scope);
    let time = 100;
    Date.now = () => time++;
    work(runtime, (test, phaseId, run) => runtime.withCoverageCarrier({ version: 1, scope: scopes[test], phaseId }, run), inline ? 'tables' : 'lines');
    Date.now = now;
    return scopes.map((scope, test) => {
      const flushed = runtime.flushBufferedServerEvidence(scope, inline);
      if (!flushed) return { events: [] };
      const events = inline ? attemptEvents(flushed) : readScopedServerEvidence(scope, flushed).slice(1);
      if (inline) {
        const results = path.join(root, `results-${test}`);
        writeRunnerEvidence(identities[test], 'passed', scope, results, [], flushed);
        assert.deepEqual(writtenEvents(records(results)[0].server), events);
      }
      return { flushed, events: events.map(({ scope: _scope, ...event }) => event) };
    });
  };
  const [tables, lines] = [observe(true), observe(false)];
  assert.deepEqual(tables.map(({ events }) => events),
    JSON.parse(JSON.stringify(lines.map(({ events }) => events)).replaceAll('-lines.', '-tables.')));
  return tables;
}

test("a module's probes are numbers, and name what its journal's lines do", async t => {
  const [{ flushed, events }, other] = await recorded(t, 'every kind', (runtime, within, how) => {
    const file = runtime.registerProbeV2({
      key: `kinds-${how}`, points: 9, pointAliases: [2, 1, 6, 5], decisionWidths: [2, 6, 7], selectionPoints: [5, 1],
    });
    const second = runtime.registerProbeV2({ key: `second-${how}`, points: 2, pointAliases: [], decisionWidths: [1] });
    within(0, undefined, () => {
      second.hit(1);
      // A place that repeats an earlier one's id is that one.
      for (const place of [0, 2, 1]) file.hit(place);
      // A selection's outcomes: short falsy and truthy are one point.
      for (const outcome of [3, 1, 0]) file.hit(5 + outcome);
      // The first condition true, the second not reached: 2 in base three.
      file.end(0, 2, 1);
      file.end(0, 1, undefined);
      // Six conditions fit a number; seven are described in the table.
      file.end(1, 3 ** 6 - 1, 1);
      file.end(2, 3 ** 7 - 1, 1);
      second.end(0, 2, 1);
      second.hit(0);
    });
    within(1, 'phase', () => file.hit(0));
  });
  const [one, two] = flushed.modules.map(([key]) => key);
  assert.deepEqual([one, two], ['second-tables', 'kinds-tables']);
  // The modules in the order the test first names them, with their sizes.
  assert.deepEqual(flushed.modules, [[one, 2, 1], [two, 9, 3]]);
  // Only what no number can name is described.
  assert.deepEqual(flushed.probes, [{ type: 'decision', id: `~d${two}.2`, vector: { values: Array(7).fill(true), outcome: true } }]);
  assert.deepEqual(events.map(({ type, id, outcome, vector }) => [type, id, vector ? vector.values.map(String).join() + ' ' + vector.outcome : outcome]), [
    ['hit', `~p${one}.1`, undefined],
    ['hit', `~p${two}.0`, undefined],
    ['hit', `~p${two}.1`, undefined],
    ['hit', `~p${two}.8`, undefined],
    ['logical', `~p${two}.8`, 'RT'],
    ['hit', `~p${two}.5`, undefined],
    ['logical', `~p${two}.5`, 'ST'],
    ['logical', `~p${two}.5`, 'SF'],
    ['decision', `~d${two}.0`, 'true,null true'],
    ['decision', `~d${two}.0`, 'false,null false'],
    ['decision', `~d${two}.1`, 'true,true,true,true,true,true true'],
    ['decision', `~d${two}.2`, 'true,true,true,true,true,true,true true'],
    ['decision', `~d${one}.0`, 'true true'],
    ['hit', `~p${one}.0`, undefined],
  ]);
  assert.deepEqual(other.flushed.modules, [['kinds-tables', 9, 3]]);
  assert.deepEqual(other.events.map(({ id, phaseId }) => [id, phaseId]), [['~pkinds-tables.0', 'phase']]);
});

test('a probe two tests take turns in is once in each, at its last time', async t => {
  const [a, b] = await recorded(t, 'turns', (runtime, within, how) => {
    const file = runtime.registerProbeV2({ key: `turns-${how}`, points: 3, pointAliases: [], decisionWidths: [1] });
    const visit = () => { for (const place of [0, 1]) file.hit(place); file.end(0, 2, 1); };
    // Within one phase of each: what the other recorded in between makes
    // every probe of it record again.
    within(0, 'p', () => {
      visit();
      within(1, 'q', visit);
      visit();
      file.hit(2);
      within(1, 'q', visit);
      visit();
    });
  });
  for (const [{ flushed, events }, phase] of [[a, 'p'], [b, 'q']]) {
    assert.equal(new Set(flushed.ids).size, flushed.ids.length);
    assert.deepEqual(events.map(({ type, id }) => `${type} ${id}`), ['hit ~pturns-tables.0', 'hit ~pturns-tables.1', 'decision ~dturns-tables.0', 'hit ~pturns-tables.2'].slice(0, flushed.ids.length));
    assert.ok(events.every((event) => event.phaseId === phase));
  }
  assert.deepEqual(a.events.map(({ timestampMs }) => timestampMs), [113, 114, 115, 109]);
  assert.deepEqual(b.events.map(({ timestampMs }) => timestampMs), [110, 111, 112]);
});

test('a module evaluated again has the numbers it had, and its probes are recorded once', async t => {
  const [again, shared] = await recorded(t, 'again', (runtime, within, how) => {
    // Each evaluation, as an import with a new query makes one, knows only
    // what it recorded itself.
    within(0, undefined, () => {
      for (let i = 0; i < 3; i++) {
        const file = runtime.registerProbeV2({ key: `again-${how}`, points: 2, pointAliases: [], decisionWidths: [1] });
        file.hit(1);
        file.end(0, 2, 1);
        runtime.registerProbeV2({ key: `between-${how}`, points: 1, pointAliases: [], decisionWidths: [] }).hit(0);
      }
    });
    // Two places with one id are one decision.
    within(1, undefined, () => {
      const file = runtime.registerProbeV2({ key: `shared-${how}`, points: 0, pointAliases: [], decisionWidths: [1, 1], decisionAliases: [1, 0] });
      for (const place of [1, 0]) file.end(place, 2, 1);
    });
  });
  assert.deepEqual(again.flushed.modules, [['again-tables', 2, 1], ['between-tables', 1, 0]]);
  assert.deepEqual(again.events.map(({ id }) => id), ['~pagain-tables.1', '~dagain-tables.0', '~pbetween-tables.0']);
  assert.deepEqual(shared.flushed.modules, [['shared-tables', 0, 2]]);
  assert.deepEqual(shared.events.map(({ id }) => id), ['~dshared-tables.0']);
});

test('a probe recorded again once the epochs start over is still once in its test', async t => {
  const [{ flushed, events }] = await recorded(t, 'over', (runtime, within, how) => {
    const file = runtime.registerProbeV2({ key: `over-${how}`, points: 2, pointAliases: [], decisionWidths: [1] });
    // The context that takes the last epoch, and then the first, records
    // nothing: the test's own has the same epoch after it as before.
    const startOver = (phase) => {
      for (const state of globalThis.__SUPERCOV_MCDC_STATES__.values()) state.probeV2NextEpoch = 4294967294;
      within(1, phase, () => {});
    };
    for (const phase of ['first', 'second']) {
      startOver(phase);
      within(0, 'p', () => { file.hit(0); file.end(0, 2, 1); file.hit(1); });
    }
  });
  assert.deepEqual(flushed.modules, [['over-tables', 2, 1]]);
  assert.deepEqual(events.map(({ id, timestampMs }) => [id, timestampMs]), [['~pover-tables.0', 103], ['~dover-tables.0', 104], ['~pover-tables.1', 105]]);
});

test('large buffered journals preserve order and report a failed write', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-buffered-journal-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const previous = process.env.SUPERCOV_SERVER_EVIDENCE_ROOT;
  process.env.SUPERCOV_SERVER_EVIDENCE_ROOT = root;
  t.after(() => {
    if (previous === undefined) delete process.env.SUPERCOV_SERVER_EVIDENCE_ROOT;
    else process.env.SUPERCOV_SERVER_EVIDENCE_ROOT = previous;
  });
  const runtime = await import('../../runtime/javascript/runtime.mjs');
  const { runnerExecutionScope, readScopedServerEvidence } = await import('../../runtime/javascript/runnerEvidence.cjs');
  const { serverEvidencePath } = await import('../../runtime/javascript/transport.cjs');
  const record = (name, count) => {
    const scope = runnerExecutionScope({ runner: 'node:test', name });
    runtime.beginBufferedServerEvidence(scope);
    runtime.withCoverageCarrier({ version: 1, scope }, () => {
      for (let i = 0; i < count; i++) runtime.coverageHit(name + i);
    });
    return scope;
  };
  const scope = record('large', 16385);
  const journal = runtime.flushBufferedServerEvidence(scope);
  const events = readScopedServerEvidence(scope, journal);
  assert.equal(events.length, 16386);
  assert.equal(events[0].type, 'values');
  for (let i = 1; i < events.length; i++) {
    assert.equal(events[i].id, 'large' + (i - 1));
    assert.equal(events[i].scope, events[0].scope);
  }
  const blocked = record('blocked', 1);
  fs.mkdirSync(serverEvidencePath(blocked), { recursive: true });
  assert.throws(() => runtime.flushBufferedServerEvidence(blocked), { code: 'SUPERCOV_EVIDENCE_TRANSPORT_FAILED' });
});

test('repeated probes stay with the attempt that is active when they run', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-alternating-attempts-'));
  const env = process.env;
  const now = Date.now;
  process.env = { ...env, SUPERCOV_SERVER_EVIDENCE_ROOT: root, SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: '0' };
  t.after(() => {
    Date.now = now;
    process.env = env;
    fs.rmSync(root, { recursive: true, force: true });
  });
  const runtime = await import('../../runtime/javascript/runtime.mjs');
  const { runnerExecutionScope } = await import('../../runtime/javascript/runnerEvidence.cjs');
  const file = runtime.registerProbeV2({ key: 'overlap', points: 1, decisionWidths: [2] });
  const [a, b] = ['first', 'second'].map(name => runnerExecutionScope({ runner: 'node:test', name }));
  runtime.beginBufferedServerEvidence(a);
  runtime.beginBufferedServerEvidence(b);
  const reach = (scope, phaseId, time) => {
    Date.now = () => time;
    runtime.withCoverageCarrier({ version: 1, scope, phaseId }, () => {
      file.hit(0);
      file.end(0, 2, 1);
    });
  };
  const observed = () => runtime.coverageSnapshot().decisions.find(d => d.id === '~doverlap.0');
  reach(a, 'before', 21);
  observed().vectors[0].values[0] = false;
  reach(b, 'before', 32);
  reach(a, 'after', 23);
  reach(b, 'after', 34);
  reach(a, 'before', 20);
  const check = (scope, before, after) => {
    const events = attemptEvents(runtime.flushBufferedServerEvidence(scope, true));
    assert.deepEqual(events, [['before', before], ['after', after]].flatMap(([phaseId, timestampMs]) => [
      { type: 'hit', id: '~poverlap.0', timestampMs, phaseId, scope },
      { type: 'decision', id: '~doverlap.0', vector: { values: [true, null], outcome: true }, timestampMs, phaseId, scope },
    ]));
    events[1].vector.outcome = false;
  };
  check(a, 20, 23);
  reach(b, 'before', 45);
  check(b, 45, 34);
  assert.deepEqual(observed().vectors, [{ values: [true, null], outcome: true }]);
  runtime.resetCoverage();
  assert.equal(observed(), undefined);
  runtime.beginBufferedServerEvidence(a);
  reach(a, 'before', 51);
  reach(a, 'after', 52);
  check(a, 51, 52);
  assert.deepEqual(observed().vectors, [{ values: [true, null], outcome: true }]);
});
