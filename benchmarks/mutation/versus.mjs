#!/usr/bin/env node
// node benchmarks/mutation/versus.mjs <artifacts dir> [<dir> ...]
// Each workflow run puts three sibling directories in one results artifact.
import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { basename, dirname, join, relative, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { joinMutants, readStrykerMutants, readSupercovMutants } from './supercov-join.mjs';

const json = (file) => JSON.parse(readFileSync(file, 'utf8'));
const corpus = json(new URL('./corpus.json', import.meta.url)).projects;
const variants = [
  ['stryker-cold', ['stryker-cold']],
  ['supercov-mutants', ['supercov-strong']],
  ['supercov-after-run', ['supercov-measure', 'supercov-strong']],
];

function readRun(dir, [name, phases]) {
  const root = join(dir, name);
  const result = json(join(root, 'result.json'));
  const { project, commit, scenario, variant, machine, versions } = result;
  const stryker = name === 'stryker-cold';
  assert.equal(scenario, stryker ? 'stryker-cold' : 'supercov-cold');
  assert.equal(variant ?? null, name === 'supercov-mutants' ? 'first' : null);
  assert.ok(commit && machine?.cpus && versions?.node, 'missing revision or environment');
  const spec = corpus.find((p) => p.name === project);
  assert.ok(spec, 'unknown project');
  let seconds = 0;
  for (const phase of ['tests', ...phases]) {
    const matches = result.phases.filter((p) => p.name === phase);
    assert.ok(matches.length === 1 && matches[0].exitCode === 0, `${name} did not finish ${phase} successfully`);
    if (phase === 'tests') continue;
    const { wallS } = matches[0];
    assert.ok(Number.isFinite(wallS) && wallS > 0, `missing time for ${phase}`);
    seconds += wallS;
  }
  const tests = json(join(root, 'tests.json'));
  // pathe embeds the absolute checkout path in some test names.
  const relativeName = (text) => text.replaceAll(`/${name}/mutation-bench/`, '/mutation-bench/');
  const outcomes = tests.testResults.flatMap((suite) => suite.assertionResults.map((a) =>
    JSON.stringify([relativeName(suite.name), relativeName(a.fullName), a.status]))).sort();
  assert.ok(outcomes.length && outcomes.length === tests.numTotalTests && tests.numFailedTests === 0, 'incomplete baseline tests');
  let mutants;
  if (stryker) {
    mutants = readStrykerMutants(json(join(root, 'stryker-cold.json')));
  } else {
    const { summary } = json(join(root, 'supercov-strong.result.json'));
    assert.ok(summary.commandExitCode === 0 && !Object.values(summary.notRun).some(Boolean), 'incomplete strong pass');
    const lines = readFileSync(join(root, 'supercov-strong.mutants.jsonl'), 'utf8').trim().split('\n').map(JSON.parse);
    mutants = readSupercovMutants(JSON.stringify(lines), spec.mutate);
    assert.ok(summary.mutants === lines.length && mutants.length === lines.length, 'incomplete or out-of-scope mutant list');
    assert.equal(new Set(mutants.map((m) => m.id)).size, mutants.length, 'duplicate mutant IDs');
  }
  assert.ok(mutants.length, 'empty mutant report');
  return { project, commit, machine, versions, outcomes, mutants, seconds };
}

function detected({ status }) {
  if (['Killed', 'Timeout'].includes(status)) return true;
  if (['Survived', 'NoCoverage'].includes(status)) return false;
  return null;
}

function score(mutants) {
  const verdicts = mutants.map(detected).filter((v) => v !== null);
  assert.ok(verdicts.length, 'no verdicts');
  return `${(100 * verdicts.filter(Boolean).length / verdicts.length).toFixed(1)}% of ${verdicts.length}`;
}

export function compare(reference, candidate) {
  const { pairs, supercovOnly, strykerOnly, ambiguous } = joinMutants(candidate, reference);
  const disagreements = [];
  let agree = 0;
  let undecided = 0;
  for (const [s, r] of pairs) {
    if (detected(s) === null || detected(r) === null) undecided++;
    else if (detected(s) === detected(r)) agree++;
    else disagreements.push(`${s.id} (StrykerJS ${r.status}, Supercov ${s.status})`);
  }
  return { agree, disagreements, undecided, unmatched: [strykerOnly.length, supercovOnly.length], ambiguous: ambiguous.length };
}

export function report(roots) {
  const rows = [];
  const details = [];
  const machines = [];
  const excluded = [];
  for (const root of roots) {
    const groups = new Set(readdirSync(root, { recursive: true })
      .filter((f) => basename(f) === 'result.json')
      .map((f) => dirname(dirname(resolve(root, f)))));
    for (const dir of groups) {
      const label = relative(resolve(root), dir) || basename(resolve(root));
      try {
        const [ref, first, after] = variants.map((variant) => readRun(dir, variant));
        const lines = [];
        const differences = [];
        for (const run of [first, after]) {
          const method = run === first ? 'mutants' : 'measure + test';
          for (const key of ['project', 'commit', 'machine', 'outcomes']) {
            assert.deepEqual(run[key], ref[key], `different ${key} across runs`);
          }
          for (const key of ['node', 'vitestProject']) assert.equal(run.versions[key], ref.versions[key], `${key} differs`);
          const { agree, disagreements, undecided, unmatched, ambiguous } = compare(ref.mutants, run.mutants);
          assert.ok(agree + disagreements.length, 'no shared verdicts');
          const title = `${ref.project} (${label}), ${method}`;
          for (const diff of disagreements) differences.push(`- ${title} — ${diff}`);
          const times = [ref, run].map(({ seconds }) => seconds.toFixed(2) + ' s');
          lines.push(`| ${title} | ${ref.versions.stryker} / ${run.versions.supercovBinaryKey || run.versions.supercov} | ${times.join(' | ')} | ${(ref.seconds / run.seconds).toFixed(2)}× | ${score(ref.mutants)} | ${score(run.mutants)} | ${agree} | ${disagreements.length} | ${undecided} | ${unmatched.join(' / ')} | ${ambiguous} |`);
        }
        assert.equal(first.versions.supercov, after.versions.supercov, 'different Supercov versions');
        assert.equal(first.versions.supercovBinaryKey, after.versions.supercovBinaryKey, 'different Supercov revisions');
        rows.push(...lines);
        machines.push(`- ${ref.project} (${label}) at ${ref.commit} — ${ref.outcomes.length} tests, ${ref.machine.cpus} CPUs ${ref.machine.cpuModel ?? ''}`);
        details.push(...differences);
      } catch (error) {
        const path = variants.map(([name]) => join(dir, name, 'result.json')).find(existsSync);
        let project;
        try { project = json(path).project; } catch { project = 'unknown project'; }
        excluded.push(`- ${project} (${label}) — ${error.code === 'ENOENT' ? 'missing ' + basename(error.path) : error.message.split('\n')[0]}`);
      }
    }
  }
  const lines = [
    'Each pair uses one runner, revision and set of baseline test outcomes. Speed is StrykerJS time divided by Supercov time. Both Supercov paths include measurement.',
    '',
    'Scores use each tool’s own decided mutants. Agreement compares detection on matched mutants, counting killed and timed out as detected, survived and uncovered as undetected. Undecided pairs are separate. Ambiguous matches count as unmatched.',
    '',
    '| Project and command | Versions (StrykerJS / Supercov) | StrykerJS | Supercov | Speed | StrykerJS score | Supercov score | Agree | Differ | Undecided | Unmatched (S / SC) | Ambiguous |',
    '| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |',
    ...rows,
  ];
  if (machines.length) lines.push('', '### Workloads', '', ...machines);
  if (details.length) lines.push('', '### Different verdicts', '', ...details);
  if (!rows.length && !excluded.length) excluded.push('- No results found');
  if (excluded.length) lines.push('', '### Excluded runs', '', ...excluded);
  return { markdown: lines.join('\n'), excluded };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { markdown, excluded } = report(process.argv.slice(2));
  console.log(markdown);
  if (excluded.length) process.exitCode = 1;
}
