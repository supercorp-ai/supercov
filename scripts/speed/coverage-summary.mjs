// The small score files from coverage-competitors.yml, one per public
// project and tool. Never compare the seconds of two different runners.
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { kinds } from './coverage-score.mjs';

const target = 1.05;
const mean = (values) => Math.exp(values.reduce((sum, n) => sum + Math.log(n), 0) / values.length);
const ratio = (value) => value > target && Number(value.toFixed(3)) === target ? '>1.050×' : `${value.toFixed(3)}×`;

const withinTarget = (row, kind) => row[kind].supercov / row[kind].plain <= target;

function counts(label, rows, passes) {
  const count = (test) => `${rows.filter(test).length}/${rows.length}`;
  const phases = kinds.map((kind) => count((row) => passes(row, kind)));
  const all = count((row) => kinds.every((kind) => passes(row, kind)));
  return `| ${label} | ${phases.join(' | ')} | ${all} |`;
}

export function report(rows) {
  const valid = rows.filter((row) => !row.reason);
  const missing = rows.filter((row) => row.reason);
  const unverified = valid.filter((row) => !row.countsChecked);
  const lines = [
    '## Coverage speed',
    '',
    `Supercov time divided by plain test time. The target is at most ${target}× in each language. Each column uses the geometric mean of the per-case ratios of median times. A case pairs one project and one coverage tool on one runner.`,
    '',
    '| Language | Cases | First | Repeat | After an edit | Repeat ≤ 1.05× | Faster than tool on repeat | Test totals checked in every timed run |',
    '| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |',
  ];
  const languages = [...new Set(valid.map((row) => row.language))].sort();
  const groups = languages.map((language) => {
    const cases = valid.filter((row) => row.language === language);
    const averages = Object.fromEntries(kinds.map((kind) =>
      [kind, mean(cases.map((row) => row[kind].supercov / row[kind].plain))]));
    return { language, cases, averages };
  });
  for (const { language, cases, averages } of groups) {
    const wins = cases.filter(({ warm }) => warm.supercov < warm.native).length;
    const checks = cases.filter((row) => row.countsChecked).length;
    const times = kinds.map((kind) => ratio(averages[kind])).join(' | ');
    lines.push(`| ${language} | ${cases.length} | ${times} | ${averages.warm <= target ? 'Yes' : 'No'} | ${wins}/${cases.length} | ${checks}/${cases.length} |`);
  }
  if (groups.length) {
    lines.push('', `### Runs at or below ${target}× plain test time`, '',
      'The last column counts the same languages or cases meeting the target on the first run, on repeat and after an edit.', '',
      '| Measure | First | Repeat | After an edit | All three |',
      '| --- | ---: | ---: | ---: | ---: |',
      counts('Language averages', groups, (group, kind) => group.averages[kind] <= target),
      counts('Languages meeting the target in every included case', groups,
        (group, kind) => group.cases.every((row) => withinTarget(row, kind))),
      counts('Individual cases', valid, withinTarget));
    const verified = valid.filter((row) => row.countsChecked && row.blocking === 0);
    if (verified.length) lines.push(counts('Cases with checked test totals and no reported limits', verified, withinTarget));
  }
  const paired = valid.filter((row) => row.answers);
  if (paired.length) {
    const matched = paired.filter((row) => row.answers === 'identical').length;
    const varying = paired.filter((row) => row.answers === 'variable');
    const once = paired.filter((row) => row.answers === 'single match');
    lines.push('', '### Coverage answers from paired builds', '',
      `Both samples from both builds matched after normalization in ${matched} of ${paired.length} included cases.`);
    if (varying.length) {
      lines.push('', 'Answers varied within a build. These times need a separate accuracy check.', '',
        varying.map((row) => row.project).join(', '));
    }
    if (once.length) {
      lines.push('', 'Only one matching sample per build was available for ' + once.map((row) => row.project).join(', ') + '.');
    }
  }
  const checked = valid.filter((row) => row.blocking === 0);
  const limited = valid.filter((row) => row.blocking > 0);
  if (checked.length || limited.length) {
    lines.push('', '### Coverage checks', '',
      'The times above include runs with reported measurement limits. A limit means Supercov could not measure part of the code. A valid run can still have limits.');
    if (checked.length) {
      const wins = checked.filter(({ warm }) => warm.supercov < warm.native).length;
      lines.push('', `Without reported limits in any round, Supercov was faster on repeat in ${wins} of ${checked.length} comparisons.`);
    }
    if (limited.length) {
      lines.push('', 'Cases with measurement limits, with the highest number of blocking limits in a single run', '',
        limited.map((row) => `${row.project} (${row.blocking})`).join(', '));
    }
  }
  const go = valid.filter((row) => row.goTestCount);
  const dart = valid.filter((row) => row.dartTestCount);
  if (dart.length) {
    lines.push('', 'Dart checks each test file, title and outcome in every saved run against separate plain and native coverage runs with JSON reporting.', '',
      dart.map((row) => `${row.project} (${row.dartTestCount})`).join(', '));
  }
  if (go.length) {
    lines.push('', 'Go checks the packages in every timed round. A separate untimed run compares test and subtest names and outcomes, including skips.', '',
      go.map((row) => `${row.project} (${row.goTestCount})`).join(', '));
  }
  const saved = go.filter((row) => row.goSavedTestCount);
  if (saved.length) {
    lines.push('', 'Top-level outcomes saved by Supercov in each timed run and checked against the separate plain Go run', '',
      saved.map((row) => `${row.project} (${row.goSavedTestCount})`).join(', '));
  }
  if (unverified.length) {
    lines.push('', 'Provisional times included where the runners did not print comparable test totals in every round', '',
      unverified.map((row) => row.project).join(', '));
  }
  if (missing.length) {
    lines.push('', '### Excluded cases', '', ...missing.map(({ project, reason }) => `- ${project} — ${reason}`));
  }
  const pairs = missing.filter((row) => row.plainPair);
  if (pairs.length) {
    lines.push('', '### Plain tests and Supercov only', '',
      'The other tool failed. These cases matched test totals in every plain and Supercov run. They stay out of the averages and rankings.', '',
      '| Case | Plain repeat | Supercov repeat | First | Repeat | After an edit |',
      '| --- | ---: | ---: | ---: | ---: | ---: |');
    for (const { project, plainPair: pair } of pairs) {
      const ratios = kinds.map((kind) => ratio(pair[kind].supercov / pair[kind].plain));
      lines.push(`| ${project} | ${pair.warm.plain.toFixed(3)} s | ${pair.warm.supercov.toFixed(3)} s | ${ratios.join(' | ')} |`);
    }
  }
  const gaps = valid.map((row) => {
    const savings = kinds.map((kind) => {
      const { plain, supercov } = row[kind];
      return Math.max(0, supercov / plain - target) * plain * 1000;
    });
    return { row, savings, largest: Math.max(...savings) };
  }).filter(({ largest }) => largest > 0).sort((a, b) => b.largest - a.largest);
  if (gaps.length) {
    lines.push('', `### Time above ${target}× plain test time`, '',
      'Each row shows the time to save in each phase, starting with the largest gap. A dash means the phase meets the target. The last three columns show repeat medians and the ratio to plain tests.', '',
      '| Case | First | Repeat | After an edit | Plain repeat | Other tool | Supercov repeat |',
      '| --- | ---: | ---: | ---: | ---: | ---: | ---: |');
    for (const { row, savings } of gaps) {
      const needed = savings.map((ms) => ms === 0 ? '—' : ms < 0.1 ? '<0.1 ms' : `${ms.toFixed(1)} ms`);
      const { plain, native, supercov } = row.warm;
      const times = [plain, native, supercov].map((s) => `${s.toFixed(3)} s`);
      lines.push(`| ${row.project} | ${needed.join(' | ')} | ${times.join(' | ')} (${ratio(supercov / plain)}) |`);
    }
  }
  return lines.join('\n') + '\n';
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const directory = process.argv[2];
  const rows = JSON.parse(process.env.PROJECTS).map((project) => {
    const file = join(directory, `score-${project}.json`);
    return existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : { project, reason: 'job did not produce a score' };
  });
  process.stdout.write(report(rows));
}
