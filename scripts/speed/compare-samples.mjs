// Compare the same normalized answers as canonical-answers.mjs after all
// timing has finished. A single ripgrep export is hundreds of megabytes.
// Use one child per file so neither the four records nor their sorted
// copies have to coexist in memory.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFileSync, mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { normalized } from './canonical.mjs';
import { answerChunks } from './write-answers.mjs';

const script = fileURLToPath(import.meta.url);
const digest = value => createHash('sha256').update(JSON.stringify(value)).digest('hex');

function visit(value, include) {
  for (const [file, records] of Object.entries(value.evidence ?? {})) {
    if (file.startsWith('server/attempts/') && file.endsWith('.jsonl')) {
      // The first scope owns the journal, even where individual hits
      // inherit it. Large journals have a header and a content hash.
      const first = records[0];
      const scope = first?.scope ?? first?.header?.scope;
      if (scope?.testId) include(['journal', scope.testId, scope.retry], [file, records]);
    } else if (file.endsWith('.mcdc.jsonl') || (file.startsWith('results/') && file.endsWith('/mcdc.json'))) {
      // Numeric paths and worker names can depend on which test finished
      // first. Compare duplicate attempts independently of their neighbours.
      for (const record of records) {
        include(['result', record.testFile, record.testId ?? record.test, record.retry], record);
      }
    }
  }
}

function fingerprints(path) {
  const value = normalized(path);
  const byTest = new Map();
  const include = (identity, record) => {
    const key = digest(identity);
    if (!byTest.has(key)) byTest.set(key, []);
    byTest.get(key).push(digest(record));
  };
  visit(value, include);
  // A mutant's candidates or verdict can change while another mutant
  // varies with a random test. Check each identity independently.
  for (const mutant of value.mutants?.data?.mutants ?? []) include(['mutant', mutant.id], mutant);
  const tests = Object.fromEntries([...byTest].map(([key, rows]) => [key, digest(rows.sort())]));
  // Hash each view separately. A variable test can change the whole export
  // even when a query or the build manifest differs in both pairs. Keep
  // chunking large answers, including the complete evidence, as before.
  const views = {};
  for (const [name, view] of Object.entries(value)) {
    const hash = createHash('sha256');
    for (const chunk of answerChunks({ [name]: view })) hash.update(chunk);
    views[name] = hash.digest('hex');
  }
  const stable = { ...views };
  for (const name of ['manifest.json', 'coverage-model.json', 'frontend.json']) {
    const records = value.evidence?.[name];
    if (records) stable[name] = digest(records.map(digest));
  }
  for (const [key, rows] of byTest) stable[key] = rows.length;
  return { all: digest(views), stable, tests };
}

// A test can take a random branch and lose a different branch every
// time. Inspect the individual observations only for tests that vary.
// Keep one export in memory at a time, then read one test at a time.
function saveRecords(path, directory, sample) {
  const keys = new Set(JSON.parse(readFileSync(0, 'utf8')));
  visit(normalized(path), (identity, record) => {
    const key = digest(identity);
    if (!keys.has(key)) return;
    const value = identity[0] === 'journal' ? record[1] : record;
    appendFileSync(join(directory, key), JSON.stringify([sample, value]) + '\n');
  });
}

function differentObservation(lines) {
  const seen = new Map();
  for (const line of lines) {
    const [sample, record] = JSON.parse(line);
    const include = (...parts) => {
      const key = JSON.stringify(parts);
      seen.set(key, (seen.get(key) ?? 0) | sample);
    };
    if (Array.isArray(record)) {
      // A journal can vary even when one observation is missing in both
      // runs of a build. A scope applies until another event replaces it.
      let scope;
      for (const { scope: owner, ...event } of record) {
        if (owner && owner !== 'previous') {
          // A TAP setup can get a fresh attempt ID on every run. Compare
          // observations by test, retry and phase, keeping the complete
          // journal (including IDs and order) in the first comparison.
          scope = { ...owner };
          delete scope.attemptId;
        }
        include('journal', scope, event);
      }
      continue;
    }
    for (const field of ['status', 'expectedStatus', 'attribution', 'role']) include(field, record[field]);
    const inspect = (source, trace) => {
      for (const hit of trace.hits ?? []) include(source, 'hit', hit);
      for (const entry of trace.comparisons ?? []) {
        for (const outcome of entry.outcomes) include(source, 'comparison', entry.id, outcome);
      }
      for (const kind of ['decisions', 'logicals']) {
        for (const entry of trace[kind] ?? []) {
          for (const vector of entry.vectors ?? []) include(source, kind, entry.id, vector);
        }
      }
    };
    inspect('result', record);
    for (const source of ['runtime', 'browser']) {
      for (const trace of record[source] ?? []) inspect(source, trace);
    }
  }
  // Bits 1 and 2 are the two original samples, 4 and 8 the two new
  // ones. Duplicate attempts and repeated hits only set a bit once.
  for (const mask of seen.values()) {
    if (mask === 3 || mask === 12) return true;
  }
  return false;
}

if (process.argv[1] === script) {
  if (process.argv[3]) saveRecords(process.argv[2], process.argv[3], Number(process.argv[4]));
  else process.stdout.write(JSON.stringify(fingerprints(process.argv[2])));
}

export function compareSamples(directory, single) {
  const command = (label) => ['--max-old-space-size=6144', script, join(directory, label + '.json')];
  const sample = (label) => JSON.parse(execFileSync(process.execPath, command(label), {
    encoding: 'utf8', maxBuffer: 64 * 1024 * 1024,
  }));
  const a = sample('before');
  const b = sample('supercov');
  if (single) return a.all === b.all ? 'single match' : 'single difference';
  const nextA = sample('before-2');
  const nextB = sample('supercov-2');
  if (a.all === nextA.all && b.all === nextB.all) {
    return a.all === b.all ? 'identical' : 'different';
  }
  // A missing view or attempt count is also a change. Only reject a
  // difference here when each build agrees with itself on this field.
  for (const key of new Set([...Object.keys(a.stable), ...Object.keys(b.stable)])) {
    if (a.stable[key] === nextA.stable[key] && b.stable[key] === nextB.stable[key] && a.stable[key] !== b.stable[key]) {
      return 'different';
    }
  }
  // An unrelated test can vary even when another changed both times.
  const tests = new Set([...Object.keys(a.tests), ...Object.keys(b.tests)]);
  const variable = [];
  for (const key of tests) {
    if (a.tests[key] === nextA.tests[key] && b.tests[key] === nextB.tests[key] && a.tests[key] !== b.tests[key]) {
      return 'different';
    }
    // One identical pair across builds rules out a consistent difference.
    const before = [a.tests[key], nextA.tests[key]];
    if (!before.includes(b.tests[key]) && !before.includes(nextB.tests[key])) variable.push(key);
  }
  if (!variable.length) return 'variable';
  const scratch = mkdtempSync(join(tmpdir(), 'supercov-samples-'));
  try {
    const input = JSON.stringify(variable);
    for (const [i, label] of ['before', 'before-2', 'supercov', 'supercov-2'].entries()) {
      execFileSync(process.execPath, [...command(label), scratch, String(1 << i)], { input });
    }
    for (const key of readdirSync(scratch)) {
      const lines = readFileSync(join(scratch, key), 'utf8').trimEnd().split('\n');
      if (differentObservation(lines)) return 'different';
    }
    return 'variable';
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}
