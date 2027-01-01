// Take inventory outside the timed interval. A checkout can hold many earlier
// samples, with tied timestamps or a newer timestamp on an older directory.
import assert from 'node:assert/strict';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

export function runIds(dir) {
  const store = join(dir, '.supercov', 'runs');
  if (!existsSync(store)) return new Set();
  return new Set(readdirSync(store, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && /^run_[0-9a-f]{16}$/.test(entry.name))
    .map((entry) => entry.name));
}

export function recordedRun(dir, earlier, text) {
  const fresh = [...runIds(dir)].filter((id) => !earlier.has(id));
  assert.equal(fresh.length, 1, `expected one new coverage run in ${dir}, found ${fresh.length}`);
  const [run] = fresh;
  const metadata = JSON.parse(readFileSync(join(dir, '.supercov', 'runs', run, 'run.json'), 'utf8'));
  assert.equal(metadata.id, run, 'the saved coverage run has a different ID');
  const announced = [...text.matchAll(/^\[coverage\] evidence: .*[/\\]\.supercov[/\\]runs[/\\]([^/\\\r\n]+)[/\\]evidence\.raw\.gz\r?$/gm)];
  if (announced.length) {
    assert.deepEqual(announced.map((match) => match[1]), [run], 'the command reported different coverage evidence');
  }
  return { run, timings: runTimings(metadata, text) };
}

// CTest counts programs, and many Python and Ruby runners print only
// progress dots. Compare individual saved cases across all timed builds.
// C++ setup records appear in the same list. Keep them in the comparison.
export function savedSuite(tests, summary) {
  const ids = new Set();
  const results = [];
  let skipped = 0;
  for (const { id, name, outcome, provenance } of tests) {
    assert.ok(typeof id === 'string' && id && !ids.has(id), 'missing or duplicate test ID');
    ids.add(id);
    if (provenance.kind === 'background') {
      assert.equal(outcome, 'unknown');
      continue;
    }
    assert.ok(typeof name === 'string' && name, 'missing test name');
    assert.ok(outcome === 'passed' || outcome === 'skipped', `unexpected outcome for ${id}`);
    if (outcome === 'skipped') skipped++;
    results.push(JSON.stringify([id, name, provenance.runner, outcome]));
  }
  assert.ok(summary.tests > 0);
  assert.equal(results.length, summary.tests + summary.setups, 'incomplete saved test list');
  assert.equal(skipped, summary.testOutcomes.skipped);
  assert.equal(summary.tests - skipped, summary.testOutcomes.passed);
  return results.sort();
}

// run.json is written before publication finishes. The CLI reports that
// additional time to the nearest tenth of a millisecond. Use it only when
// the six saved phases agree. Older binaries may print no timing line.
const phases = ['initializationMs', 'workspacePreparationMs', 'adapterSetupMs',
  'instrumentedBuildMs', 'testCommandMs', 'evidencePublicationMs'];

export function runTimings({ timings, durationMs }, text) {
  if (!timings) return undefined;
  const lines = text.match(/^\[supercov\] timings .+$/gm);
  if (lines?.length !== 1) return timings;
  const fields = lines[0].split(' ').slice(2);
  const names = ['initialization', 'workspace', 'setup', 'build', 'tests', 'evidence', 'publication', 'total'];
  if (fields.length !== names.length) return timings;
  const values = fields.map((field, i) => {
    const match = /^([a-z]+)=(-?\d+(?:\.\d)?)ms$/.exec(field);
    return match?.[1] === names[i] ? Number(match[2]) : NaN;
  });
  if (values.some((value) => !Number.isFinite(value) || value < 0)) return timings;
  if (phases.some((key, i) => !Number.isFinite(timings[key]) || Math.abs(timings[key] - values[i]) > 0.050001)) return timings;
  const [publicationMs, commandMs] = values.slice(-2);
  if (!Number.isFinite(durationMs) || Math.abs(durationMs + publicationMs - commandMs) > 0.100001) return timings;
  return { ...timings, publicationMs, commandMs };
}
