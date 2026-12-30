// The small score files from coverage-competitors.yml, one per public
// project and tool. Never compare the seconds of two different runners.
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { kinds } from './coverage-score.mjs';

const target = 1.05;
const mean = (values) => Math.exp(values.reduce((sum, n) => sum + Math.log(n), 0) / values.length);
const ratio = (value) => value > target && Number(value.toFixed(3)) === target ? '>1.050×' : `${value.toFixed(3)}×`;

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
  for (const language of languages) {
    const group = valid.filter((row) => row.language === language);
    const ratios = kinds.map((kind) => mean(group.map((row) => row[kind].supercov / row[kind].plain)));
    const wins = group.filter(({ warm }) => warm.supercov < warm.native).length;
    const checks = group.filter((row) => row.countsChecked).length;
    lines.push(`| ${language} | ${group.length} | ${ratios.map(ratio).join(' | ')} | ${ratios[1] <= target ? 'Yes' : 'No'} | ${wins}/${group.length} | ${checks}/${group.length} |`);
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
  if (go.length) {
    lines.push('', 'Go checks the packages in every timed round. A separate untimed run compares test and subtest names and outcomes, including skips.', '',
      go.map((row) => `${row.project} (${row.goTestCount})`).join(', '));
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
  lines.push('', '### Time above the repeat target', '',
    'The last column shows how much time Supercov needs to save on each repeat to reach 1.05×. The project artifacts contain all rounds and the coverage answers.', '',
    '| Case | Plain | Other tool | Supercov | Repeat | To save |',
    '| --- | ---: | ---: | ---: | ---: | ---: |');
  const excess = ({ warm }) => warm.supercov - target * warm.plain;
  for (const row of valid.filter((row) => excess(row) > 0).sort((a, b) => excess(b) - excess(a))) {
    const { plain, native, supercov } = row.warm;
    const times = [plain, native, supercov].map((s) => `${s.toFixed(3)} s`).join(' | ');
    lines.push(`| ${row.project} | ${times} | ${ratio(supercov / plain)} | ${(1000 * excess(row)).toFixed(1)} ms |`);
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
