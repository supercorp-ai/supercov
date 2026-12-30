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
  for (const [file, records] of Object.entries(value.evidence ?? {})) {
    if (!file.startsWith('results/') || !file.endsWith('/mcdc.json')) continue;
    for (const record of records) {
      // The numeric path can depend on which test finished first. Keep
      // duplicate attempts and compare a test independently of its neighbours.
      const key = digest([record.testFile, record.test, record.retry]);
      if (!byTest.has(key)) byTest.set(key, []);
      byTest.get(key).push(digest(record));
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
