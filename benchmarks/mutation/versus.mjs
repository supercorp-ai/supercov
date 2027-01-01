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
  // A file that throws while registering tests can leave zero failed
  // assertions. Its suite still failed and the baseline is incomplete.
  assert.ok(tests.success === true && tests.numFailedTestSuites === 0 &&
    tests.testResults.every((suite) => suite.status !== 'failed'), 'failed baseline suite');
  // pathe embeds the absolute checkout path in some test names.
  const relativeName = (text) => text.replaceAll(`/${name}/mutation-bench/`, '/mutation-bench/');
  const outcomes = tests.testResults.flatMap((suite) => suite.assertionResults.map((a) =>
    JSON.stringify([relativeName(suite.name), relativeName(a.fullName), a.status]))).sort();
  assert.ok(outcomes.length && outcomes.length === tests.numTotalTests && tests.numFailedTests === 0, 'incomplete baseline tests');
  let mutants;
  if (stryker) {
    mutants = readStrykerMutants(json(join(root, 'stryker-cold.json')));
  } else {
    const { run, mutantSet, summary } = json(join(root, 'supercov-strong.result.json'));
    assert.ok(summary.commandExitCode === 0 && !Object.values(summary.notRun).some(Boolean), 'incomplete strong pass');
    const lines = readFileSync(join(root, 'supercov-strong.mutants.jsonl'), 'utf8').trim().split('\n').map(JSON.parse);
    mutants = readSupercovMutants(JSON.stringify(lines), spec.mutate);
    assert.ok(summary.mutants === lines.length && mutants.length === lines.length, 'incomplete or out-of-scope mutant list');
    assert.equal(new Set(mutants.map((m) => m.id)).size, mutants.length, 'duplicate mutant IDs');
    const saved = json(join(root, 'supercov-strong.strong-mutation.json'));
    assert.ok(run && run === saved.run && mutantSet && mutantSet === saved.mutantSet, 'different saved strong pass');
    assert.equal(Object.keys(saved.mutants).length, mutants.length, 'incomplete saved strong pass');
    const counts = { killed: 0, timeout: 0, survived: 0, noCoverage: 0, equivalent: 0, error: 0, unviable: 0, unplaceable: 0 };
    for (const mutant of mutants) {
      const { anchor, ...verdict } = mutant.strong ?? {};
      assert.deepEqual(verdict, saved.mutants[mutant.id], `different exported verdict for ${mutant.id}`);
      const key = verdict.status === 'no-coverage' ? 'noCoverage' : verdict.status;
      assert.ok(Object.hasOwn(counts, key), `missing verdict for ${mutant.id}`);
      counts[key]++;
      assert.ok(!(detected(mutant) && ['not-reached', 'not-infected', 'equivalent'].includes(mutant.weak)),
        `detection contradicts weak evidence for ${mutant.id}`);
    }
    for (const [status, count] of Object.entries(counts)) {
      assert.equal(summary[status], count, `wrong ${status} count`);
    }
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
  const unresolved = [];
  for (const [s, r] of pairs) {
    if (detected(s) === null || detected(r) === null) {
      unresolved.push(`${s.id} (StrykerJS ${r.status}, Supercov ${s.status})`);
    } else if (detected(s) === detected(r)) agree++;
    else disagreements.push(`${s.id} (StrykerJS ${r.status}, Supercov ${s.status})`);
  }
  return { agree, disagreements, unresolved, unmatched: [strykerOnly.length, supercovOnly.length], ambiguous: ambiguous.length };
}

// A measured run can have less weak evidence. Check the detection made
// by the two commands even where StrykerJS has no matching edit.
export function compareCommands(first, after) {
  const measured = new Map(after.map((m) => [m.id, m]));
  assert.equal(first.length, after.length, 'different Supercov mutant counts');
  const changed = [];
  for (const mutant of first) {
    const other = measured.get(mutant.id);
    assert.ok(other, `missing Supercov edit after measurement: ${mutant.id}`);
    assert.equal(mutant.original, other.original, `different original for ${mutant.id}`);
    assert.equal(mutant.rawReplacement, other.rawReplacement, `different replacement for ${mutant.id}`);
    if (detected(mutant) !== detected(other)) {
      changed.push(`${mutant.id} (mutants ${mutant.status}, measure + test ${other.status})`);
    }
  }
  return changed;
}

export function report(roots) {
  const rows = [];
  const details = [];
  const undecided = [];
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
        const pending = [];
        for (const run of [first, after]) {
          const method = run === first ? 'mutants' : 'measure + test';
          for (const key of ['project', 'commit', 'machine', 'outcomes']) {
            assert.deepEqual(run[key], ref[key], `different ${key} across runs`);
          }
          for (const key of ['node', 'vitestProject']) assert.equal(run.versions[key], ref.versions[key], `${key} differs`);
          const { agree, disagreements, unresolved, unmatched, ambiguous } = compare(ref.mutants, run.mutants);
          assert.ok(agree + disagreements.length, 'no shared verdicts');
          const title = `${ref.project} (${label}), ${method}`;
          for (const diff of disagreements) differences.push(`- ${title} — ${diff}`);
          for (const edit of unresolved) pending.push(`- ${title} — ${edit}`);
          const times = [ref, run].map(({ seconds }) => seconds.toFixed(2) + ' s');
          lines.push(`| ${title} | ${ref.versions.stryker} / ${run.versions.supercovBinaryKey || run.versions.supercov} | ${times.join(' | ')} | ${(ref.seconds / run.seconds).toFixed(2)}× | ${score(ref.mutants)} | ${score(run.mutants)} | ${agree} | ${disagreements.length} | ${unresolved.length} | ${unmatched.join(' / ')} | ${ambiguous} |`);
        }
        assert.equal(first.versions.supercov, after.versions.supercov, 'different Supercov versions');
        assert.equal(first.versions.supercovBinaryKey, after.versions.supercovBinaryKey, 'different Supercov revisions');
        const changed = compareCommands(first.mutants, after.mutants);
        if (changed.length) {
          for (const diff of changed) details.push(`- ${ref.project} (${label}) — ${diff}`);
          throw new Error(`Supercov commands disagree on detection for ${changed.length} of ${first.mutants.length} edits`);
        }
        rows.push(...lines);
        machines.push(`- ${ref.project} (${label}) at ${ref.commit} — ${ref.outcomes.length} tests, ${ref.machine.cpus} CPUs ${ref.machine.cpuModel ?? ''}`);
        details.push(...differences);
        undecided.push(...pending);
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
  if (undecided.length) lines.push('', '### Undecided pairs', '', ...undecided);
  if (!rows.length && !excluded.length) excluded.push('- No results found');
  if (excluded.length) lines.push('', '### Excluded runs', '', ...excluded);
  return { markdown: lines.join('\n'), excluded };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { markdown, excluded } = report(process.argv.slice(2));
  console.log(markdown);
  if (excluded.length) process.exitCode = 1;
}
