// Every answer a run gives, normalised so that two runs of the same suite
// compare equal unless what they measured differs:
//
//   node scripts/speed/answers.mjs <supercov binary> <project> <run id> <out.json> [--quick]
//
// The run's summary and every view of it, every file, every line of every
// file (with its tests and phases), every decision (MC/DC vectors and
// witness pairs), every test, the mutants and their candidates, and every
// record of its evidence. --quick, for a large run, leaves out the files,
// lines, decisions and, past 300, the tests: each is a query of its own.
// Random ids (run, attempt, worker, test key), times, process ids and paths
// are replaced by stable names, and independent records sorted. A change meant
// not to change what Supercov measures leaves two runs' files equal byte for
// byte (docs/performance.md, "Prove a speed-up changes nothing").
import { writeFile } from 'node:fs/promises';
import { answerChunks } from './write-answers.mjs';
import { answerPaths, fixtureScope } from './answer-paths.mjs';
import { answerOrder } from './answer-order.mjs';
import { allMutants } from './mutant-pages.mjs';
import { logRecords } from './log-records.mjs';
import { readArchive } from './archive.mjs';
import { unpacked } from './snapshot-events.mjs';
import { recordedTestId } from '../../runtime/javascript/runnerEvidence.cjs';
import assert from 'node:assert/strict';
import { constants as bufferConstants } from 'node:buffer';
import { createHash } from 'node:crypto';
import { execFile, spawnSync } from 'node:child_process';
import { readFileSync, writeFileSync, existsSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';

const [binary, project, run, out] = process.argv.slice(2);
const quick = process.argv.includes('--quick');
const runDir = join(project, '.supercov/runs', run);

function query(args) {
  const result = spawnSync(binary, ['runs', run, ...args, '--json'], { cwd: project, encoding: 'utf8', maxBuffer: 1 << 30 });
  return answer(args, result);
}

// Every page reopens the run. The quick comparison can read all rows in
// one export after the first page, which supplies the summary and count.
// A binary from before the JSON Lines export still has the paged query.
function exportMutants() {
  const result = spawnSync(binary, ['runs', run, 'mutants', '--format', 'jsonl'], { cwd: project, maxBuffer: 1 << 30 });
  if (result.status !== 0) return undefined;
  const rows = [];
  const bytes = result.stdout;
  for (let start = 0; start < bytes.length;) {
    const end = bytes.indexOf(10, start);
    rows.push(JSON.parse(bytes.toString('utf8', start, end < 0 ? bytes.length : end)));
    if (end < 0) break;
    start = end + 1;
  }
  return rows;
}

function answer(args, result) {
  try {
    return JSON.parse(result.stdout);
  } catch {
    return { failed: args.join(' '), status: result.status, stderr: result.stderr.slice(0, 500) };
  }
}

// Once the run and its mutant summary are stored, the individual
// decision and test lookups are independent. Compare all of them, in
// the same order, with up to four CLI processes reading the index.
async function queryEach(view, keys) {
  const values = {};
  const work = keys.sort().values();
  async function read() {
    for (const key of work) {
      const args = [view, key, '--limit', '0'];
      values[key] = await new Promise((resolve, reject) => {
        execFile(binary, ['runs', run, ...args, '--json'],
          { cwd: project, encoding: 'utf8', maxBuffer: 1 << 30 }, (error, stdout, stderr) => {
            if (error && typeof error.code !== 'number') return reject(error);
            resolve(answer(args, { stdout, stderr, status: error?.code ?? 0 }));
          });
      });
    }
  }
  await Promise.all(Array.from({ length: 4 }, read));
  return values;
}

// Some node:test attempts exceed V8's maximum string length. Compare
// every observation in order without ever turning the whole file into
// a string. Each event starts with its type, including the scope header.
function* batches(bytes, inline) {
  let start = 0;
  while (start < bytes.length) {
    const boundary = bytes.indexOf(inline ? '},{"type":' : '\n', start + 1024 * 1024);
    const end = boundary < 0 ? bytes.length : boundary + 1;
    const text = bytes.subarray(start, end).toString();
    yield inline ? JSON.parse('[' + text + ']') : text.trimEnd().split('\n').map(line => JSON.parse(line));
    start = end + Number(inline);
  }
}

// Releases up to 5.2.13 wrote a finished test's records as blocks, each with
// its own probes and phases, which can exceed V8's limit too. The writer emits
// each separately, starting with its probes: decode one at a time,
// independently of the Rust reader.
const compactField = ',"server":{"scope":';
function* blockBatches(bytes) {
  const marker = ',"blocks":[';
  const at = bytes.indexOf(marker);
  assert.ok(at > 0);
  yield [{ type: 'inline-values', scope: JSON.parse(bytes.subarray(0, at)) }];
  let start = at + marker.length;
  const boundary = '},{"probes":[';
  while (start < bytes.length) {
    const next = bytes.indexOf(boundary, start);
    const end = next < 0 ? bytes.length : next + 1;
    const { probes, phases, rows } = JSON.parse(bytes.subarray(start, end));
    yield rows.flatMap(([phase, timestampMs, ids]) => ids.map(id => {
      assert.ok(id in probes && phase in phases && Number.isSafeInteger(timestampMs));
      return { ...probes[id], timestampMs, ...(phases[phase] === null ? {} : { phaseId: phases[phase] }), scope: 'previous' };
    }));
    start = end + 1;
  }
}

// Later ones write a log, whose numbers are far below it.
function* logBatches({ scope, log }) {
  yield [{ type: 'inline-values', scope }];
  for (const record of logRecords(log)) yield [{ ...record, scope: 'previous' }];
}

// The last of them say what names a test, and once whose its record is: the
// same with the test's id written out, where it was.
const named = '{"registration":';
function withId({ registration, scope, ...record }) {
  const testId = recordedTestId({ registration, ...record });
  const { testKey, retry, attemptId, ...writer } = scope ?? {};
  return { testId, ...(scope ? { scope: { ...writer, testId, testKey, retry, attemptId } } : {}), ...record };
}

// The same of a journal, each record a line of its own as those wrote it.
function journalText(text) {
  if (!text.includes('{"log":')) return text;
  return text.split('\n').filter(Boolean).map((line) => {
    const { log } = JSON.parse(line);
    return log ? [...logRecords(log)].map((record) => `${JSON.stringify(record)}\n`).join('') : `${line}\n`;
  }).join('');
}

function largeAttempt(parts, inline) {
  const hash = createHash('sha256');
  let header;
  let count = 0;
  for (const events of parts) {
    for (const event of events) {
      if (!header) {
        assert.equal(event.type, inline ? 'inline-values' : 'values');
        header = { ...event, type: 'values' };
        continue;
      }
      assert.equal(event.scope, inline ? 'previous' : undefined);
      const { scope, timestampMs, ...record } = event;
      hash.update(JSON.stringify(record).replaceAll(header.scope.attemptId, 'ATTEMPT') + '\n');
      count++;
    }
  }
  return { header, count, digest: hash.digest('hex') };
}

function largeEntry(entries, path, bytes) {
  if (path.startsWith('server/attempts/')) {
    entries.push({ path, text: JSON.stringify(largeAttempt(batches(bytes, false), false)) });
    return;
  }
  assert.ok(path.endsWith('.mcdc.jsonl'));
  let start = 0;
  while (start < bytes.length) {
    const end = bytes.indexOf(10, start);
    assert.ok(end > start);
    const line = bytes.subarray(start, end);
    start = end + 1;
    const own = line.indexOf(named) === 0 && withId(JSON.parse(line));
    const compact = line.includes(compactField);
    if (own ? !own.server?.log : !compact && line.length <= bufferConstants.MAX_STRING_LENGTH) {
      entries.push({ path, text: own ? JSON.stringify(own) : line.toString() });
      continue;
    }
    let result = own;
    let records;
    if (own) records = logBatches({ scope: own.scope, log: own.server.log });
    else {
      const field = compact ? compactField : ',"server":[';
      const at = line.indexOf(field);
      const tail = compact ? '}}' : ']}';
      assert.ok(at > 0 && line.subarray(-tail.length).toString() === tail);
      result = JSON.parse(line.subarray(0, at).toString() + ',"server":[]}');
      const data = line.subarray(at + field.length, -tail.length);
      records = !compact ? batches(data, true)
        : data.includes(',"blocks":[') ? blockBatches(data.subarray(0, -1))
          : logBatches(JSON.parse(`{"scope":${data}}`));
    }
    // A small result as the array of events older writers kept, and what a
    // larger one holds beside it.
    const first = [];
    for (let part; first.length <= 16384 && !(part = records.next()).done;) for (const event of part.value) first.push(event);
    if (first.length <= 16384) {
      entries.push({ path, text: JSON.stringify({ ...result, server: first }) });
      continue;
    }
    const attempt = largeAttempt((function* () { yield first; yield* records; })(), true);
    assert.deepEqual(result.scope, attempt.header.scope);
    entries.push({ path, text: JSON.stringify({ ...result, server: [] }) });
    entries.push({ path: `server/attempts/${result.scope.attemptId}.jsonl`, text: JSON.stringify(attempt) });
  }
}

function archive() {
  const entries = [];
  for (const { path, bytes } of readArchive(join(runDir, 'evidence.raw.gz'))) {
    if (bytes.length > bufferConstants.MAX_STRING_LENGTH ||
        (path.endsWith('.mcdc.jsonl') && [compactField, named].some((field) => bytes.includes(field)))) largeEntry(entries, path, bytes);
    else entries.push({ path, text: path.startsWith('server/') ? journalText(bytes.toString()) : bytes.toString() });
  }
  return entries;
}

const entries = archive();
// Stable names for the random ids: an attempt by its test and retry, the run as RUN.
const names = new Map();
names.set(run, 'RUN');
const keys = new Map();
for (const { text } of entries)
  for (const [, test, key, retry, attempt] of text.matchAll(/"testId":"([^"]+)","testKey":"([0-9a-z-]+)","retry":(\d+),"attemptId":"([0-9a-z-]+)"/g)) {
    names.set(attempt, `ATTEMPT(${test}#${retry})`);
    keys.set(key, test);
  }
// A node:test attempt is its test's key, its retry and the process's random
// token (`<key>-<retry>-<token>`), also where no scope beside it names the
// test. For a while builds of main wrote its random half without the leading
// zeros.
for (const { path, text } of entries)
  for (const [attempt, key, retry] of `${path}\n${text}`.matchAll(/\b([0-9a-f]{24}|[0-9a-z]{7,}(?:-\d+)?)-(\d+)-([0-9a-z]{6,11})\b/g))
    if (!names.has(attempt) && (keys.has(key) || key.length === 24)) names.set(attempt, `ATTEMPT(${keys.get(key) ?? key}#${retry})`);
// A key is named after the attempts, which begin with it. For a while it was
// the digits its test's id ends with.
for (const [key, test] of keys) if (!test.endsWith(key)) names.set(key, `KEY(${test})`);

// Shared test and phase identifiers recur in millions of observations.
// Normalize each spelling once after the name table is complete.
const spellings = new Map();
function scrub(value, key) {
  if (typeof value === 'string') {
    // Pool assignment can vary between identical runs. Keep each event's
    // test, attempt, phase and retry, independent of which worker wrote it.
    if (key === 'workerId') return 'WORKER';
    if (key === 'testKey' && keys.has(value)) return `KEY(${keys.get(value)})`;
    if (spellings.has(value)) return spellings.get(value);
    let text = answerPaths(value, project);
    for (const [from, to] of names) if (text.includes(from)) text = text.split(from).join(to);
    text = text.replace(/run_[0-9a-f]{16}/g, 'RUN').replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?Z/g, 'TIME');
    text = text.replace(/pid-\d+-[0-9a-z]+/g, 'PID');
    spellings.set(value, text);
    return text;
  }
  if (Array.isArray(value)) {
    const items = value.map((item) => scrub(item, key));
    return answerOrder(key, items);
  }
  // Each event whole, by name and without its time, so that a sorted snapshot
  // compares with one whose writer packed the same events another way. Some of
  // those leave out what there is none of.
  if ((key === 'runtime' || key === 'browser') && (value?.hits || value?.log)) {
    const { decisions = [], hits = [], events = [], logicals = [], ...rest } = unpacked(value);
    return scrub({ ...rest, decisions, hits, logicals, events: events.map(({ id, type, phaseId, environment, vector }) =>
      ({ id, type, phaseId, environment, vector })) });
  }
  if (value && typeof value === 'object') {
    if (key === 'scope') value = fixtureScope(value, project);
    const object = {};
    for (const name of Object.keys(value).sort()) {
      if (/^(timestampMs|startedAtMs|endedAtMs|durationMs|at|t|pid|ppid|generatedAt|createdAt|duration|elapsedMs|timings|sha256|bytes|size|mtime.*|.*Ms)$/.test(name)) continue;
      if (name === 'child' && value.event === 'child-exit' && typeof value.child === 'number') continue;
      object[scrub(name)] = scrub(value[name], name);
    }
    return object;
  }
  return value;
}

const answers = {};
// The mutants first: asking for them stores their summary, which the run's
// summary then shows.
answers.mutants = allMutants(query, quick ? exportMutants : undefined);
const summary = query([]);
answers.summary = summary;
for (const view of ['files', 'gaps', 'kinds', 'runners', 'scope']) answers[view] = query([view, '--limit', '0']);
answers.minimize = query(['minimize']);
answers.withoutEvidence = query(['tests', 'without-evidence', '--limit', '0']);
const files = (answers.files.data?.files ?? []).map((file) => file.file);
answers.file = {};
answers.line = {};
answers.decision = {};
// Every line of every file: one query each where the run is small (it gives
// the line's phases too), else all of a file's lines in one, and each
// decision of the manifest on its own.
const manifest = entries.find((entry) => entry.path === 'manifest.json');
const decisionLines = new Set((manifest ? JSON.parse(manifest.text).decisions ?? [] : []).map((decision) => `${decision.file}:${decision.line}`));
const sizes = files.map((file) => (existsSync(join(project, file)) ? readFileSync(join(project, file), 'utf8').split('\n').length : 0));
const single = sizes.reduce((sum, lines) => sum + lines, 0) <= 3000;
const list = join(tmpdir(), `answers-${process.pid}.txt`);
// --quick asks for no file, line or decision: on a large app's run each is
// a query of its own, and the run's evidence, compared record by record,
// is what they are all worked out from.
if (!quick) files.forEach((file, index) => {
  answers.file[file] = query(['file', file, '--limit', '0']);
  const locations = Array.from({ length: sizes[index] }, (_, line) => `${file}:${line + 1}`);
  if (single) for (const location of locations) answers.line[location] = query(['line', location, '--limit', '0']);
  else if (locations.length > 0) {
    writeFileSync(list, `${locations.join('\n')}\n`);
    for (const answer of query(['line', '--from-file', list, '--limit', '0']).data?.lines ?? [])
      answers.line[`${answer.location.file}:${answer.location.line}`] = answer;
  }
});
if (!quick) answers.decision = await queryEach('decision', [...decisionLines]);
// Every test the run holds, by id.
const tests = new Set();
for (const answer of Object.values(answers.line))
  for (const test of (answer.data ?? answer).tests ?? []) tests.add(test.id);
answers.test = {};
// A large suite's tests are each in the evidence and in its lines' answers:
// asked one by one only where there are a few hundred.
if (!quick || tests.size <= 300)
  answers.test = await queryEach('test', [...tests]);

// The evidence, entry by entry: a JSON Lines entry as its set of records.
answers.evidence = {};
for (const { path, text } of entries) {
  // Entries named by a process or a random token are one group: their
  // records together, whoever wrote them.
  const name = scrub(path)
    .replace(/^execution\.host\..*\.jsonl$/, 'execution.host.jsonl')
    .replace(/^server\/background\/process-.*\.jsonl$/, 'server/background/process.jsonl')
    .replace(/^playwright-(worker|status)-.*\.mcdc\.jsonl$/, 'playwright-$1.mcdc.jsonl')
    .replace(/^vitest-(worker|status)-.*\.mcdc\.jsonl$/, 'vitest-$1.mcdc.jsonl')
    .replace(/^node-test-process.*\.jsonl$/, 'node-test-process.jsonl')
    .replace(/^node_test-.*\.mcdc\.jsonl$/, 'node_test.mcdc.jsonl');
  if (/\.jsonl$/.test(path)) (answers.evidence[name] ??= []).push(...text.split('\n').filter(Boolean).map((line) => JSON.parse(line)));
  else (answers.evidence[name] ??= []).push(/\.json$/.test(path) ? JSON.parse(text) : text);
}
// A worker's journal has a new random name every run. Compare its
// association by file and contents. Keep every original observation in
// the run-wide comparison too, including journals with no known owner.
const journals = new Map(entries.filter(({ path }) => path.startsWith('server/background/'))
  .map(({ path, text }) => [path, text]));
for (const timing of answers.evidence['node-test-process.jsonl'] ?? []) {
  delete timing.worker;
  if (timing.background === undefined) continue;
  const path = `server/background/${timing.background}`;
  assert.ok(journals.has(path), `missing or multiply claimed journal for ${timing.file}`);
  const records = journals.get(path).split('\n').filter(Boolean).map(line => JSON.parse(line));
  journals.delete(path);
  const digest = createHash('sha256').update(JSON.stringify(scrub(records))).digest('hex');
  (answers.nodeTestJournals ??= []).push([timing.file, digest]);
  delete timing.background;
}
// Compare each event with its complete scope, in the order received.
for (const entries of Object.values(answers.evidence)) {
  for (const entry of entries) {
    if (entry?.server?.[0]?.type === 'inline-values' && entry.server.length > 16384) {
      const attempt = largeAttempt([entry.server], true);
      assert.deepEqual(entry.scope, attempt.header.scope);
      const path = scrub(`server/attempts/${entry.scope.attemptId}.jsonl`);
      answers.evidence[path] = [attempt, ...(answers.evidence[path] ?? [])];
      entry.server = [];
      continue;
    }
    if (!Array.isArray(entry?.server) || entry.server.length === 0 || !entry.scope) continue;
    const path = scrub(`server/attempts/${entry.scope.attemptId}.jsonl`);
    const journal = answers.evidence[path] ?? [];
    // A local attempt transports its events once. Expand the two views
    // older writers kept so the comparison checks every record of both,
    // including the scope boundary and any later journal appends.
    if (entry.server[0].type === 'inline-values') {
      const [{ scope: owner }, ...events] = entry.server;
      assert.deepEqual(owner, entry.scope);
      const batch = events.map(({ scope, ...event }) => {
        if (scope !== 'previous') throw new Error('unexpected scope in a local attempt');
        return event;
      });
      answers.evidence[path] = [{ type: 'values', scope: owner }, ...batch, ...journal];
      entry.server = [];
      continue;
    }
    let previous;
    for (const record of entry.server) {
      if (record.scope === 'previous') {
        if (!previous) throw new Error('missing previous scope');
        record.scope = previous;
      }
      previous = record.scope;
    }
    // Where another process had begun the attempt's journal, a result of the
    // releases up to 5.2.13 held a copy of it. The report joins it now: see
    // that the copy had nothing of its own, and leave it out.
    if (entry.server[0].type === 'values') {
      let current;
      const held = new Set(journal.map(({ scope = current, ...record }) => {
        current = scope;
        return JSON.stringify(scrub({ ...record, scope }));
      }));
      for (const record of entry.server)
        assert.ok(held.has(JSON.stringify(scrub(record))), `${entry.test}: its journal has no ${JSON.stringify(record)}`);
      entry.server = [];
    }
  }
}
await writeFile(out, answerChunks(scrub(answers)));
console.log(`${out}: ${files.length} files, ${Object.keys(answers.line).length} lines, ${Object.keys(answers.decision).length} decisions, ${tests.size} tests, ${entries.length} evidence entries`);
