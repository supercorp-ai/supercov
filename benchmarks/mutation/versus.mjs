#!/usr/bin/env node
// StrykerJS against a published Supercov, from the result.json files of
// run-job.mjs's stryker-cold and supercov-cold jobs (one directory each):
//
//   node benchmarks/mutation/versus.mjs <dir> [<dir> ...]
//
// Prints a Markdown table: each tool's whole wall time (StrykerJS: set-up,
// dry run and mutants; Supercov: the measured run and the strong pass), the
// mutants each decided and its mutation score, and the machine.
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { dirname, join } from 'node:path';

const results = process.argv
  .slice(2)
  .flatMap((dir) => readdirSync(dir, { recursive: true }).filter((f) => String(f).split('/').pop() === 'result.json').map((f) => join(dir, String(f))))
  .map((file) => ({ file, ...JSON.parse(readFileSync(file, 'utf8')) }));

const wall = (result, names) => result.phases.filter((p) => names.includes(p.name)).reduce((sum, p) => sum + p.wallS, 0);

// StrykerJS's mutation-testing-elements report, copied beside result.json.
function strykerScore(result) {
  const report = join(dirname(result.file), 'stryker-cold.json');
  if (!existsSync(report)) return null;
  const counts = {};
  for (const file of Object.values(JSON.parse(readFileSync(report, 'utf8')).files)) {
    for (const mutant of file.mutants) counts[mutant.status] = (counts[mutant.status] ?? 0) + 1;
  }
  return counts;
}

// Supercov's mutants with their strong verdicts, one JSON object a line.
function supercovScore(result) {
  const list = join(dirname(result.file), 'supercov-strong.mutants.jsonl');
  if (!existsSync(list)) return null;
  const counts = {};
  for (const line of readFileSync(list, 'utf8').split('\n').filter(Boolean)) {
    const mutant = JSON.parse(line);
    const verdict = mutant.strong?.status ?? (mutant.status === 'not-reached' ? 'no-coverage' : `weak ${mutant.status}`);
    counts[verdict] = (counts[verdict] ?? 0) + 1;
  }
  return counts;
}

const score = (c) => {
  if (!c) return '';
  const get = (...keys) => keys.reduce((sum, k) => sum + (c[k] ?? 0), 0);
  const detected = get('Killed', 'Timeout', 'killed', 'timeout');
  const total = detected + get('Survived', 'NoCoverage', 'survived', 'no-coverage', 'noCoverage');
  return total ? `${((100 * detected) / total).toFixed(1)}% of ${total}` : '';
};

const rows = [];
for (const r of results) {
  if (r.scenario === 'stryker-cold') rows.push(['StrykerJS', wall(r, ['stryker-cold']), score(strykerScore(r)), r]);
  if (r.scenario === 'supercov-cold') {
    const label = r.variant === 'first' ? '`supercov mutants`' : 'measured run, then `supercov runs latest mutants test`';
    rows.push([`${r.versions?.supercov ?? 'Supercov'}: ${label}`, wall(r, ['supercov-measure', 'supercov-strong']), score(supercovScore(r)), r]);
  }
}
rows.sort((a, b) => a[1] - b[1]);
console.log('| tool | project | wall time | mutation score | machine |');
console.log('| --- | --- | ---: | --- | --- |');
for (const [tool, seconds, scored, r] of rows) {
  const m = r.machine ?? {};
  console.log(`| ${tool} | ${r.project} | ${seconds.toFixed(1)} s | ${scored} | ${m.cpus ?? '?'} CPUs ${m.cpuModel ?? ''} |`);
}
