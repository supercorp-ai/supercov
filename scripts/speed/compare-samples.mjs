// Compare the same normalized answers as canonical-answers.mjs after all
// timing has finished. A single ripgrep export is hundreds of megabytes.
// Use one child per file so neither the four records nor their sorted
// copies have to coexist in memory.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { normalized } from './canonical.mjs';

const script = fileURLToPath(import.meta.url);
const digest = value => createHash('sha256').update(JSON.stringify(value)).digest('hex');

function fingerprints(path) {
  const value = normalized(path);
  const byTest = new Map();
  const include = (identity, record) => {
    const key = digest(identity);
    if (!byTest.has(key)) byTest.set(key, []);
    byTest.get(key).push(digest(record));
  };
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
  const tests = Object.fromEntries([...byTest].map(([key, rows]) => [key, digest(rows.sort())]));
  return { all: digest(value), tests };
}

if (process.argv[1] === script) {
  process.stdout.write(JSON.stringify(fingerprints(process.argv[2])));
}

export function compareSamples(directory, single) {
  const sample = (label) => JSON.parse(execFileSync(process.execPath, [
    '--max-old-space-size=6144', script, join(directory, label + '.json'),
  ], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 }));
  const a = sample('before');
  const b = sample('supercov');
  if (single) return a.all === b.all ? 'single match' : 'single difference';
  const nextA = sample('before-2');
  const nextB = sample('supercov-2');
  if (a.all === nextA.all && b.all === nextB.all) {
    return a.all === b.all ? 'identical' : 'different';
  }
  // An unrelated test can vary even when another changed both times.
  const tests = new Set([...Object.keys(a.tests), ...Object.keys(b.tests)]);
  for (const key of tests) {
    if (a.tests[key] === nextA.tests[key] && b.tests[key] === nextB.tests[key] && a.tests[key] !== b.tests[key]) {
      return 'different';
    }
  }
  return 'variable';
}
