import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import test from 'node:test';
import { modulesOf, numbersOf } from '../../scripts/speed/log-records.mjs';
import { attemptEvents, journalEvents } from './fixtures/attempt-events.mjs';
import { tell } from './fixtures/clock.mjs';

const reporter = new URL('../../runtime/javascript/vitestReporter.mjs', import.meta.url).href;
const atomic = new URL('../../runtime/javascript/atomic.cjs', import.meta.url).href;
const runner = new URL('../../runtime/javascript/runnerEvidence.cjs', import.meta.url).href;
const transport = new URL('../../runtime/javascript/transport.cjs', import.meta.url).href;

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
  // can share the evidence directory. A writer in one that finds its journal
  // grown by someone else starts a new one rather than interleaving with it.
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-evidence-foreign-'));
  try {
    const result = spawnSync(process.execPath, ['--input-type=module', '-e', `
      import fs from 'node:fs';
      import { appendEvidenceRecord } from ${JSON.stringify(atomic)};
      appendEvidenceRecord(${JSON.stringify(directory)}, 'vitest-worker', { testId: 'one' });
      const [journal] = fs.readdirSync(${JSON.stringify(directory)});
      fs.appendFileSync(${JSON.stringify(directory)} + '/' + journal, JSON.stringify({ testId: 'clone' }) + '\\n');
      appendEvidenceRecord(${JSON.stringify(directory)}, 'vitest-worker', { testId: 'two' });
    `], { encoding: 'utf8', env: { ...process.env, SUPERCOV_EVIDENCE_DIR: directory, SUPERCOV_EXECUTION_LOG_SHARD: 'guest' } });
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

test('where each test is to be on disk, so is what other processes recorded for it', () => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-synced-journal-'));
  try {
    const synced = (durable) => {
      const result = spawnSync(process.execPath, ['--input-type=module', '-e', `
        import fs from 'node:fs';
        import path from 'node:path';
        import { syncBuiltinESMExports } from 'node:module';
        const opened = new Map(), synced = [];
        const { openSync, fsyncSync } = fs;
        fs.openSync = (file, ...rest) => { const fd = openSync(file, ...rest); opened.set(fd, file); return fd; };
        fs.fsyncSync = (fd) => { synced.push(opened.get(fd)); return fsyncSync(fd); };
        syncBuiltinESMExports();
        const { runnerExecutionScope, writeRunnerEvidence } = (await import(${JSON.stringify(runner)})).default;
        const { serverEvidencePath } = (await import(${JSON.stringify(transport)})).default;
        const journals = ['asked a server', 'on its own'].map((name) => {
          const identity = { runner: 'node:test', name };
          const scope = runnerExecutionScope(identity);
          const journal = serverEvidencePath(scope);
          if (name !== 'on its own') {
            fs.mkdirSync(path.dirname(journal), { recursive: true });
            fs.writeFileSync(journal, '{}\\n');
          }
          writeRunnerEvidence(identity, 'passed', scope);
          return journal;
        });
        console.log(JSON.stringify(synced.map((file) => journals.includes(file) ? 'the journal of ' + journals.indexOf(file) : /\\.mcdc\\.jsonl$/.test(file) ? 'the results' : 'a directory')));
      `], { encoding: 'utf8', env: { ...process.env, SUPERCOV_RUN_ID: 'run', SUPERCOV_EVIDENCE_DIR: path.join(directory, `results-${durable}`),
        SUPERCOV_SERVER_EVIDENCE_ROOT: path.join(directory, `server-${durable}`), SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: durable } });
      assert.equal(result.status, 0, result.stderr);
      return JSON.parse(result.stdout).filter((what) => what !== 'a directory');
    };
    assert.deepEqual(synced('1'), ['the journal of 0', 'the results', 'the results']);
    assert.deepEqual(synced('0'), []);
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

// What a test's records are written in grows with them, and the next test's
// has what it left: each says what it recorded still, and no more.
test('what a test reached is in its own line of the journal, however much that is', async t => {
  const [large, small] = await recorded(t, 'large', (runtime, within, how) => {
    // Numbers of every length, forward and back: 16 of each make the text
    // longer than any that a log starts with.
    const files = [1, 5, 40000, 90].map((points, at) => runtime.registerProbeV2({
      key: `large-${at}-${how}`, points, pointAliases: [], decisionWidths: Array(points).fill(1),
    }));
    within(0, undefined, () => {
      for (let place = 0; place < 40000; place += 9) {
        files[2].hit(39999 - place);
        files[2].end(place, 2, 1);
        for (const [at, points] of [[0, 1], [1, 5], [3, 90]]) files[at].hit(place % points);
        files[3].end(place % 90, 1, 0);
      }
    });
    within(1, undefined, () => files[3].hit(1));
  });
  assert.ok(large.flushed.log.ids.length > 20000, String(large.flushed.log.ids.length));
  assert.equal(large.events.length, 2 * 4445 + 1 + 5 + 10 + 10);
  assert.deepEqual(small.events.map(({ id }) => id), ['~plarge-3-result.1']);
});

test('a test with thousands of assertions says the same in its result and its journal', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-probe-table-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = process.env;
  process.env = { ...env, SUPERCOV_SERVER_EVIDENCE_ROOT: root, SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: '0' };
  t.after(() => { process.env = env; });
  const runtime = await import('../../runtime/javascript/runtime.mjs');
  const { runnerExecutionScope, writeRunnerEvidence } = await import('../../runtime/javascript/runnerEvidence.cjs');
  const { serverEvidencePath } = await import('../../runtime/javascript/transport.cjs');
  const observe = (name, inline) => {
    const identity = { runner: 'node:test', name };
    const scope = runnerExecutionScope(identity);
    runtime.beginBufferedServerEvidence(scope);
    let time;
    try {
      tell(() => time);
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
    } finally { tell(); }
    return { identity, scope, log: runtime.flushBufferedServerEvidence(scope, inline) };
  };
  const { identity, scope, log } = observe('in its result', true);
  const result = path.join(root, 'results');
  writeRunnerEvidence(identity, 'passed', scope, result, [], log);
  const [record] = records(result);
  const local = attemptEvents(record.server, scope);
  assert.equal(local.length, 250 * 81 + 1);
  // Each probe is described once, and each phase.
  assert.equal(record.server.log.probes.length, 82);
  assert.equal(record.server.log.contexts.length, 250);
  assert.deepEqual([local[0], local[80], local[81]].map(({ timestampMs, phaseId }) => [timestampMs, phaseId]),
    [[100, 'phase0'], [100, 'phase0'], [101, 'phase1']]);
  // The phase that resumed has the one vector it had not seen.
  assert.deepEqual(local.at(-1), { type: 'decision', id: 'choice', vector: { values: [false, null], outcome: false }, timestampMs: 92, phaseId: 'phase0', scope });
  const other = observe('in its journal', false);
  assert.equal(other.log, undefined);
  const [header, ...journal] = journalEvents(serverEvidencePath(other.scope));
  assert.deepEqual(header, { type: 'values', scope: other.scope.toJSON() });
  assert.deepEqual(journal, local.map((event) => ({ ...event, scope: other.scope.toJSON() })));
});

test('an assertion that resumes adds what it had not seen, and keeps when it saw the rest', async t => {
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
  const widths = [2, 31];
  const file = runtime.registerProbeV2({ key: 'resume', points: 0, decisionWidths: widths });
  const visit = (phaseId, time, value) => {
    tell(() => time);
    runtime.withCoverageCarrier({ version: 1, scope, phaseId }, () => {
      // A decision by its place in a module, and one by its own id, as one
      // too wide for a place to encode is.
      for (const [index, width] of widths.entries()) {
        runtime.mcdcEndV2(file, index, value ? 2 : 1, value);
        const frame = runtime.mcdcBegin('wide' + width, width);
        runtime.mcdcCondition(frame, 0, value);
        runtime.mcdcEnd(frame, value);
      }
    });
  };
  try {
    visit('first', 10, true);
    visit('second', 11, true);
    visit('first', 12, false);
    visit('second', 13, true);
    visit('first', 14, false);
    visit('third', 15, true);
    visit('first', 16, true);
  } finally { tell(); }
  const events = attemptEvents(runtime.flushBufferedServerEvidence(scope, true), scope);
  assert.deepEqual(events, [['first', 10, true], ['second', 11, true], ['first', 12, false], ['third', 15, true]]
    .flatMap(([phaseId, timestampMs, outcome]) => widths.flatMap((width, i) => ['~dresume.' + i, 'wide' + width].map((id) => ({
      type: 'decision', id, timestampMs, phaseId, scope,
      vector: { outcome, values: [outcome, ...Array(width - 1).fill(null)] },
    })))));
});

// What each test of `work` records, once in its result, as written too, and
// once in its journal: all have to say the same. `work` names its modules by
// `how`, so that neither time has any the other registered.
async function recorded(t, name, work) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-numbered-'));
  const env = process.env;
  process.env = { ...env, SUPERCOV_SERVER_EVIDENCE_ROOT: root, SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: '0' };
  t.after(() => {
    tell();
    process.env = env;
    fs.rmSync(root, { recursive: true, force: true });
  });
  const runtime = await import('../../runtime/javascript/runtime.mjs');
  const { runnerExecutionScope, writeRunnerEvidence } = await import('../../runtime/javascript/runnerEvidence.cjs');
  const { serverEvidencePath } = await import('../../runtime/javascript/transport.cjs');
  const observe = (inline) => {
    const identities = ['a', 'b'].map((test) => ({ runner: 'node:test', name: `${name} ${test} ${inline}` }));
    const scopes = identities.map((identity) => runnerExecutionScope(identity));
    for (const scope of scopes) runtime.beginBufferedServerEvidence(scope);
    let time = 100;
    tell(() => time++);
    work(runtime, (test, phaseId, run) => runtime.withCoverageCarrier({ version: 1, scope: scopes[test], phaseId }, run), inline ? 'result' : 'journal');
    tell();
    return scopes.map((scope, test) => {
      const flushed = runtime.flushBufferedServerEvidence(scope, inline);
      let events;
      if (inline) {
        if (!flushed) return { events: [] };
        events = attemptEvents(flushed, scope);
        const results = path.join(root, `results-${test}`);
        writeRunnerEvidence(identities[test], 'passed', scope, results, [], flushed);
        assert.deepEqual(attemptEvents(records(results)[0].server, scope), events);
      } else {
        const journal = serverEvidencePath(scope);
        events = fs.existsSync(journal) ? journalEvents(journal).slice(1) : [];
      }
      return { flushed, events: events.map(({ scope: _scope, ...event }) => event) };
    });
  };
  const [results, journals] = [observe(true), observe(false)];
  assert.deepEqual(results.map(({ events }) => events),
    JSON.parse(JSON.stringify(journals.map(({ events }) => events)).replaceAll('-journal.', '-result.')));
  return results;
}

// Records some hits and decisions in a process of its own, and says what its
// log has of them.
function loggedAlone({ before = '', flags = [] } = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-logged-alone-'));
  try {
    const result = spawnSync(process.execPath, [...flags, '--input-type=module', '-e', `
      ${before}
      const runtime = await import(${JSON.stringify(new URL('../../runtime/javascript/runtime.mjs', import.meta.url).href)});
      const { runnerExecutionScope } = await import(${JSON.stringify(runner)});
      const scope = runnerExecutionScope({ runner: 'node:test', name: 'alone' });
      runtime.beginBufferedServerEvidence(scope);
      const file = runtime.registerProbeV2({ key: 'alone', points: 9000, pointAliases: [], decisionWidths: Array(9000).fill(1) });
      runtime.withCoverageCarrier({ version: 1, scope }, () => {
        for (let place = 0; place < 9000; place++) {
          file.hit(8999 - place);
          file.end(place, 2, 1);
        }
      });
      const { log } = runtime.flushBufferedServerEvidence(scope, true);
      console.log('LOG ' + JSON.stringify([log.modules, log.ids]));
    `], { encoding: 'utf8', maxBuffer: 1 << 28, env: { ...process.env, SUPERCOV_SERVER_EVIDENCE_ROOT: root, SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: '0' } });
    assert.equal(result.status, 0, result.stderr);
    return { output: result.stdout, log: /^LOG (.*)$/m.exec(result.stdout)[1] };
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

test('a log says the same where the runtime has no quick way to its text', () => {
  const { log } = loggedAlone();
  // More than is made into text at a time.
  assert.ok(JSON.parse(log)[1].length > 2 * 8192, log.slice(0, 100));
  assert.equal(loggedAlone({ before: 'delete Buffer.prototype.latin1Slice;' }).log, log);
});

test('V8 inlines neither what records a hit nor what records a decision', () => {
  // It inlines no function of more than 460 bytes of bytecode. Inlined, they
  // make a hot hit too large to be inlined itself.
  for (const name of ['recordHit', 'recordVector']) {
    const { output } = loggedAlone({ flags: ['--print-bytecode', `--print-bytecode-filter=${name}`] });
    const length = Number(/Bytecode length: (\d+)/.exec(output)?.[1]);
    assert.ok(length > 460, `${name}: ${length}`);
  }
});

test("a module's probes are numbers of the process", async t => {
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
  const [[one, ...first], [two, ...second]] = modulesOf(flushed.log.modules);
  // The modules in the order the test first names them. The one registered
  // last has its numbers after the other's.
  assert.deepEqual([one, two], ['second-result', 'kinds-result']);
  const [points, decisions] = [second[0], second[2]];
  assert.deepEqual([second, first], [[points, 9, decisions, 3], [points + 9, 2, decisions + 3, 1]]);
  // Only what no number can name is described.
  assert.deepEqual(flushed.log.probes, [{ type: 'decision', id: `~d${two}.2`, vector: { values: Array(7).fill(true), outcome: true } }]);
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
  assert.deepEqual(modulesOf(other.flushed.log.modules), [[two, ...second]]);
  assert.deepEqual(other.events.map(({ id, phaseId }) => [id, phaseId]), [[`~p${two}.0`, 'phase']]);
});

// What a test records in a row, in one context, is of the time it began at.
test('a probe two tests take turns in is once in each, at its first time', async t => {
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
    const ids = [...numbersOf(flushed.log.ids)].map(([, id]) => id);
    assert.equal(new Set(ids).size, ids.length);
    assert.deepEqual(flushed.log.contexts, [{ phaseId: phase }]);
    assert.deepEqual(events.map(({ type, id }) => `${type} ${id}`), ['hit ~pturns-result.0', 'hit ~pturns-result.1', 'decision ~dturns-result.0', 'hit ~pturns-result.2'].slice(0, ids.length));
    assert.ok(events.every((event) => event.phaseId === phase));
  }
  assert.deepEqual(a.events.map(({ timestampMs }) => timestampMs), [100, 100, 100, 102]);
  assert.deepEqual(b.events.map(({ timestampMs }) => timestampMs), [101, 101, 101]);
});

test('a module evaluated again has the numbers it had, and its probes are recorded once', async t => {
  const [again, shared] = await recorded(t, 'again', (runtime, within, how) => {
    // Each evaluation, as an import with a new query makes one.
    within(0, undefined, () => {
      for (let i = 0; i < 3; i++) {
        const file = runtime.registerProbeV2({ key: `again-${how}`, points: 2, pointAliases: [], decisionWidths: [1] });
        file.hit(1);
        file.end(0, 2, 1);
        runtime.registerProbeV2({ key: `between-${how}`, points: 1, pointAliases: [], decisionWidths: [] }).hit(0);
      }
      // Another version of the file, whose decision has a condition more.
      runtime.registerProbeV2({ key: `again-${how}`, points: 2, pointAliases: [], decisionWidths: [2] }).end(0, 7, 1);
    });
    // Two places with one id are one decision.
    within(1, undefined, () => {
      const file = runtime.registerProbeV2({ key: `shared-${how}`, points: 0, pointAliases: [], decisionWidths: [1, 1], decisionAliases: [1, 0] });
      for (const place of [1, 0]) file.end(place, 2, 1);
    });
  });
  const [[, points, , decisions]] = modulesOf(again.flushed.log.modules);
  assert.deepEqual(modulesOf(again.flushed.log.modules), [
    ['again-result', points, 2, decisions, 1], ['between-result', points + 2, 1, decisions + 1, 0], ['again-result', points + 3, 2, decisions + 1, 1],
  ]);
  assert.deepEqual(again.events.map(({ id, vector }) => [id, vector?.values]), [
    ['~pagain-result.1', undefined], ['~dagain-result.0', [true]], ['~pbetween-result.0', undefined], ['~dagain-result.0', [false, true]],
  ]);
  assert.deepEqual(modulesOf(shared.flushed.log.modules), [['shared-result', points + 5, 0, decisions + 2, 2]]);
  assert.deepEqual(shared.events.map(({ id }) => id), ['~dshared-result.0']);
});

test('a probe recorded again once the epochs start over is still once in its test', async t => {
  const [{ flushed, events }] = await recorded(t, 'over', (runtime, within, how) => {
    const file = runtime.registerProbeV2({ key: `over-${how}`, points: 2, pointAliases: [], decisionWidths: [1] });
    const wide = runtime.mcdcBegin(`wide-${how}.`, 40);
    // The context that takes the last epoch, and then the first, records
    // nothing: the test's own has the same epoch after it as before.
    const startOver = (phase) => {
      for (const state of globalThis.__SUPERCOV_MCDC_STATES__.values()) state.probeV2NextEpoch = 4294967294;
      within(1, phase, () => {});
    };
    for (const phase of ['first', 'second']) {
      startOver(phase);
      within(0, 'p', () => {
        file.hit(0);
        file.end(0, 2, 1);
        file.hit(1);
        runtime.coverageHit(`named-${how}.`);
        runtime.mcdcEnd(wide, true);
        runtime.compareV2(`compared-${how}.`, 1, 2, 0);
      });
    }
  });
  assert.deepEqual(modulesOf(flushed.log.modules).map(([key]) => key), ['over-result']);
  assert.deepEqual(events.map(({ id, timestampMs }) => [id, timestampMs]), [
    ['~pover-result.0', 100], ['~dover-result.0', 100], ['~pover-result.1', 100], ['named-result.', 101], ['wide-result.', 102], ['compared-result.', 103],
  ]);
});

// A test's records in a row take a short way (openLog). The same work is done
// here a second time with that way shut, and has to say the same but for when:
// the last phase that had started by then is the same.
test('what a test records in a row is what each record alone would be', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-lanes-'));
  const env = process.env;
  process.env = { ...env, SUPERCOV_SERVER_EVIDENCE_ROOT: root, SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: '0' };
  t.after(() => {
    tell();
    process.env = env;
    fs.rmSync(root, { recursive: true, force: true });
  });
  const runtime = await import('../../runtime/javascript/runtime.mjs');
  const { runnerExecutionScope } = await import('../../runtime/javascript/runnerEvidence.cjs');
  const [{ open }] = globalThis.__SUPERCOV_MCDC_STATES__.values();
  let ways = 0;
  const work = (name, seed, shut) => {
    const scopes = ['a', 'b'].map((test) => runnerExecutionScope({ runner: 'node:test', name: `${name} ${test}` }));
    for (const scope of scopes) runtime.beginBufferedServerEvidence(scope);
    const random = (below) => {
      seed = (seed * 1103515245 + 12345) % 2147483648;
      return Math.floor(seed / 65536) % below;
    };
    // Many, as each is listed once in a test, by the first of its records.
    const files = Array.from({ length: 9 }, (_, key) => runtime.registerProbeV2({
      key: `lanes-${key}`, points: 400, pointAliases: [3, 1, 7, 1], decisionWidths: [1, 2, 6, 7], decisionAliases: [1, 0], selectionPoints: [5, 1],
    }));
    let time = 1000;
    // The clock moves on by itself, and often stands still.
    tell(() => time);
    const step = (scope, depth) => {
      for (let steps = 1 + random(20); steps > 0; steps--) {
        if (random(4) === 0) time += 1;
        const file = files[random(files.length)];
        if (open.lane === open.lane) ways += 1;
        switch (random(depth > 2 ? 7 : 10)) {
          // A place the module does not have, a vector its decision cannot
          // have and what is no number are no record.
          case 0: file.end(random(4), [-1, 1.5, 3 ** 8, Number.NaN][random(4)], 1); break;
          case 1: file.hit(400 + random(3)); break;
          case 2: file.hit(random(12)); break;
          case 3: case 4: file.hit(random(400)); break;
          case 5: { const decision = random(4); file.end(decision, random(3 ** [1, 2, 6, 7][decision]), random(2)); break; }
          case 6: runtime.coverageHit(`lanes-named-${random(5)}`); break;
          case 7: runtime.withNodeAssertionPhase('assert.ok', `t.js:${random(9)}:1`, () => step(scope, depth + 1)); break;
          // One that opens beside the code that goes on.
          case 8: runtime.openNodeAssertionPhase('assert.ok', `t.js:${random(9)}:2`).close(); break;
          default: { const other = scopes[random(2)]; runtime.withCoverageCarrier({ version: 1, scope: other, phaseId: [undefined, 'p'][random(2)] }, () => step(other, depth + 1)); }
        }
      }
    };
    if (shut) Object.defineProperty(open, 'lane', { configurable: true, get: () => Number.NaN, set() {} });
    try {
      for (let turns = 0; turns < 6; turns++)
        for (const scope of scopes) runtime.withCoverageCarrier({ version: 1, scope }, () => step(scope, 0));
    } finally {
      if (shut) Object.defineProperty(open, 'lane', { configurable: true, enumerable: true, writable: true, value: Number.NaN });
      tell();
    }
    return scopes.map((scope) => {
      const phases = runtime.takeNodeAssertionPhases(scope);
      const flushed = runtime.flushBufferedServerEvidence(scope, true);
      const numbered = (id) => id.replace(scope.attemptId, '');
      return {
        phases: phases.map((phase) => ({ ...phase, id: numbered(phase.id) })),
        events: (flushed ? attemptEvents(flushed, scope) : []).map(({ scope: _scope, phaseId, ...event }) => ({ ...event, ...(phaseId && { phaseId: numbered(phaseId) }) })),
        ids: flushed?.log.ids,
      };
    });
  };
  for (let seed = 1; seed <= 200; seed++) {
    const [short, long] = [false, true].map((shut) => work(`walk ${seed} ${shut}`, seed, shut));
    for (const test of [0, 1]) {
      assert.deepEqual(short[test].ids, long[test].ids);
      assert.deepEqual(short[test].phases, long[test].phases);
      const { phases } = long[test];
      // As the report reads it (coverage_report.rs, phase_at), of the phases
      // that had started when the record was made: one that starts in the same
      // millisecond after it is not its own.
      const phaseAt = (at) => {
        const started = phases.filter(({ startedAtMs }) => startedAtMs <= at);
        const [before, last] = [started.at(-2), started.at(-1)];
        return last && last.startedAtMs === at && before?.endedAtMs === at && before.startedAtMs < at ? before.id : last?.id;
      };
      const starts = new Set(phases.map(({ startedAtMs }) => startedAtMs));
      short[test].events.forEach(({ timestampMs, ...event }, index) => {
        const { timestampMs: alone, ...same } = long[test].events[index];
        assert.deepEqual(event, same);
        assert.ok(timestampMs <= alone);
        if (event.phaseId === undefined && !starts.has(alone)) assert.equal(phaseAt(timestampMs), phaseAt(alone), `seed ${seed}, record ${index}`);
      });
    }
  }
  // The short way was there to be taken.
  assert.ok(ways > 1000, String(ways));
});

test('whichever test is active, a line is of the test whose code reached it', async t => {
  const env = process.env;
  process.env = { ...env };
  const runtime = await import('../../runtime/javascript/runtime.mjs');
  t.after(() => {
    runtime.activateCoverageScope();
    process.env = env;
  });
  const { runnerExecutionScope } = await import('../../runtime/javascript/runnerEvidence.cjs');
  const file = runtime.registerProbeV2({ key: 'active', points: 4, pointAliases: [], decisionWidths: [] });
  const [first, second, other] = ['first', 'second', 'other'].map((name) => runnerExecutionScope({ runner: 'tap', name: `active ${name}` }));
  for (const scope of [first, second, other]) runtime.beginBufferedServerEvidence(scope);

  runtime.activateCoverageScope(first);
  for (const place of [0, 1]) file.hit(place);
  runtime.withCoverageCarrier({ version: 1, scope: other }, () => {
    file.hit(0);
    // Code that carries a test makes another one active, and goes on.
    runtime.activateCoverageScope(second);
    for (const place of [0, 2]) file.hit(place);
  });
  // What carries none is that one's now.
  for (const place of [0, 1, 2]) file.hit(place);

  // A phase counts while its test is the active one.
  const phaseId = `${second.attemptId}:assertion:1`;
  runtime.activateCoverageScope(first);
  runtime.withCoverageCarrier({ version: 1, scope: second, phaseId }, () => {
    file.hit(3);
    runtime.activateCoverageScope(second);
    file.hit(3);
  });

  const reached = [first, second, other].map((scope) => attemptEvents(runtime.flushBufferedServerEvidence(scope, true), scope)
    .map(({ id, phaseId: phase }) => [id, phase]));
  assert.deepEqual(reached, [
    [['~pactive.0', undefined], ['~pactive.1', undefined]],
    [['~pactive.0', undefined], ['~pactive.1', undefined], ['~pactive.2', undefined], ['~pactive.3', undefined], ['~pactive.3', phaseId]],
    [['~pactive.0', undefined], ['~pactive.2', undefined]],
  ]);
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
  const { runnerExecutionScope } = await import('../../runtime/javascript/runnerEvidence.cjs');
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
  runtime.flushBufferedServerEvidence(scope);
  const events = journalEvents(serverEvidencePath(scope));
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
  process.env = { ...env, SUPERCOV_SERVER_EVIDENCE_ROOT: root, SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: '0' };
  t.after(() => {
    tell();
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
    tell(() => time);
    runtime.withCoverageCarrier({ version: 1, scope, phaseId }, () => {
      file.hit(0);
      file.end(0, 2, 1);
    });
  };
  reach(a, 'before', 21);
  reach(b, 'before', 32);
  reach(a, 'after', 23);
  reach(b, 'after', 34);
  reach(a, 'before', 20);
  const check = (scope, before, after) => {
    const flushed = runtime.flushBufferedServerEvidence(scope, true);
    assert.deepEqual(attemptEvents(flushed, scope), [['before', before], ['after', after]].flatMap(([phaseId, timestampMs]) => [
      { type: 'hit', id: '~poverlap.0', timestampMs, phaseId, scope },
      { type: 'decision', id: '~doverlap.0', vector: { values: [true, null], outcome: true }, timestampMs, phaseId, scope },
    ]));
  };
  check(a, 21, 23);
  reach(b, 'before', 45);
  check(b, 32, 34);
  // What a test's records are goes by the test, not by the epoch: a reset
  // starts them over, and the next attempt has them all again.
  runtime.resetCoverage();
  runtime.beginBufferedServerEvidence(a);
  reach(a, 'before', 51);
  runtime.resetCoverage();
  reach(a, 'after', 52);
  reach(a, 'before', 53);
  check(a, 51, 52);
});

for (const [durable, shared] of [[false, true], [true, true], [false, false]]) {
  test(`Bun publishes a complete snapshot before a callback ends (durable=${durable}, shared=${shared})`, (t) => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'supercov-attempt-'));
    t.after(() => fs.rmSync(directory, { recursive: true, force: true }));
    const result = spawnSync(process.execPath, ['--input-type=module', '-e', `
      import fs from 'node:fs';
      import path from 'node:path';
      import assert from 'node:assert/strict';
      let syncs = 0, interrupt = false;
      const { fsyncSync, renameSync, writeFileSync } = fs;
      fs.writeFileSync = (...args) => {
        if (interrupt && (typeof args[0] === 'number' || String(args[0]).endsWith('.bun.jsonl'))) throw new Error('interrupted');
        return writeFileSync(...args);
      };
      fs.fsyncSync = (fd) => { syncs++; return fsyncSync(fd); };
      fs.renameSync = (...args) => {
        if (interrupt) throw new Error('interrupted');
        return renameSync(...args);
      };
      const { runnerExecutionScope, writeRunnerEvidence } = (await import(${JSON.stringify(runner)})).default;
      const identity = { runner: 'bun:test', name: 'case' };
      const scope = runnerExecutionScope(identity);
      const dir = path.join(process.env.SUPERCOV_EVIDENCE_DIR, 'attempt-' + scope.attemptId);
      const journal = ${!durable && shared};
      const file = journal ? dir + '.bun.jsonl' : path.join(dir, 'mcdc.json');
      const lines = () => fs.readFileSync(file, 'utf8').trimEnd().split('\\n');
      const read = () => JSON.parse(lines().at(-1));
      const write = (status, phases) => writeRunnerEvidence(identity, status, scope, undefined, phases, [], true);
      write('unknown', []);
      assert.equal(read().status, 'unknown');
      write('unknown', ['first']);
      const before = read();
      assert.deepEqual(before.phases, ['first']);
      interrupt = true;
      assert.throws(() => write('passed', ['first', 'second']), /interrupted/);
      assert.deepEqual(read(), before);
      interrupt = false;
      write('passed', ['first', 'second']);
      assert.deepEqual(read().phases, ['first', 'second']);
      assert.equal(read().status, 'passed');
      assert.equal(lines().length, journal ? 3 : 1);
      if (journal) {
        write('unknown', []);
        fs.unlinkSync(file);
        write('unknown', ['after unlink']);
        assert.deepEqual(read().phases, ['after unlink']);
        const other = { ...identity, name: 'other' };
        const second = runnerExecutionScope(other);
        writeRunnerEvidence(other, 'unknown', second, undefined, [], [], true);
        write('passed', ['done']);
        writeRunnerEvidence(other, 'failed', second, undefined, [], [], true);
        const otherFile = path.join(process.env.SUPERCOV_EVIDENCE_DIR, 'attempt-' + second.attemptId + '.bun.jsonl');
        const otherLines = fs.readFileSync(otherFile, 'utf8').trimEnd().split('\\n');
        assert.deepEqual(otherLines.map(line => JSON.parse(line).status), ['unknown', 'failed']);
        assert.equal(read().status, 'passed');
        assert.deepEqual(read().phases, ['done']);
        fs.unlinkSync(otherFile);
      }
      const phases = Array.from({ length: 8 }, (_, i) => i);
      interrupt = true;
      assert.throws(() => write('unknown', phases), /interrupted/);
      assert.equal(read().status, 'passed');
      interrupt = false;
      write('unknown', phases);
      assert.equal(lines().length, 1);
      assert.deepEqual(read().phases, phases);
      write('passed', ['x'.repeat(8192)]);
      assert.equal(lines().length, 1);
      assert.equal(read().status, 'passed');
      assert.deepEqual(fs.readdirSync(path.dirname(file)), [path.basename(file)]);
      console.log(syncs);
    `], { encoding: 'utf8', env: { ...process.env, SUPERCOV_RUN_ID: 'run', SUPERCOV_EVIDENCE_DIR: directory,
      SUPERCOV_EXECUTION_LOG_SHARD: shared ? undefined : 'guest',
      SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: durable ? '1' : '0' } });
    assert.equal(result.status, 0, result.stderr);
    assert.ok(durable ? Number(result.stdout) >= 3 : Number(result.stdout) === 0, result.stdout);
  });
}
