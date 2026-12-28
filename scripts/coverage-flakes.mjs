// Coverage a race decides: the gaps a Self Coverage run leaves in files no
// commit has changed since main last held 100%.
//
//   node scripts/coverage-flakes.mjs coverage <gaps-dir>
//     In Self Coverage's merge job, after the slices merge: the gaps left in
//     files no commit has changed since the last main commit Self Coverage
//     held at 100%. They were covered there and are not here, with the same
//     code: coverage that depends on a race, not on the change. Writes
//     <gaps-dir>/flaky-gaps.json and says so in the step summary.
//
//   node scripts/coverage-flakes.mjs report <run-id>
//     For a Self Coverage or Slow tier run on main that failed: its flaky
//     gaps, kept in one comment on the open issue labelled `flaky-tests`
//     (scripts/flaky-tests.mjs), so a race that covers a line only some of
//     the time is fixed while it is fresh.
//
// The commands use the `gh` CLI (GH_TOKEN). The decisions are the exported
// functions, tested in tests/release/coverage-flakes.test.mjs.
import { execFileSync } from 'node:child_process';
import { appendFileSync, existsSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { trackingIssue } from './flaky-tests.mjs';

/** What marks the one comment this keeps on the tracking issue. */
export const COVERAGE_MARKER = '<!-- supercov:flaky-coverage -->';
const METRICS = ['lines', 'branches', 'mcdc'];

/** Every gap in a Self Coverage artifact's `<metric>-gaps.jsonl` files. */
export function readGaps(directory) {
  return METRICS.flatMap((metric) => {
    const path = join(directory, `${metric}-gaps.jsonl`);
    if (!existsSync(path)) return [];
    return readFileSync(path, 'utf8').split('\n').filter(Boolean).map((line) => ({ metric, ...JSON.parse(line) }));
  });
}

/**
 * The gaps in files `changed` (files changed since a commit held to 100%)
 * does not hold: covered there, uncovered here, the same code.
 */
export function flakyGaps(gaps, changed) {
  const touched = new Set(changed);
  return gaps.filter((gap) => !touched.has(gap.file));
}

/** A gap as a line: where, what, and what it misses. */
export function describeGap(gap) {
  const what = gap.metric === 'mcdc' ? `MC/DC ${gap.needs ?? gap.neededVector ?? ''}` : gap.metric === 'branches' ? `branch ${gap.missing ?? ''}` : 'line';
  return `\`${gap.file}:${gap.line}\` ${what}`.trim();
}

// ------------------------------------------------------------- the commands

const repository = () => process.env.GITHUB_REPOSITORY ?? 'supercorp-ai/supercov';

function gh(...args) {
  return execFileSync('gh', args, { encoding: 'utf8', maxBuffer: 1 << 30, stdio: ['ignore', 'pipe', 'pipe'] });
}

function git(...args) {
  return execFileSync('git', args, { encoding: 'utf8', maxBuffer: 1 << 28 }).trim();
}

function summary(text) {
  console.log(text);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${text}\n`);
}

/** The newest main commit Self Coverage measured whole and held to 100%. */
function lastHeldCommit() {
  const runs = JSON.parse(gh('run', 'list', '--repo', repository(), '--workflow', 'self-coverage.yml', '--branch', 'main',
    '--status', 'success', '--limit', '20', '--json', 'headSha,event'));
  return runs.find((run) => run.event === 'schedule' || run.event === 'push')?.headSha ?? '';
}

function coverage(directory) {
  // A measurement of the affected tests alone leaves every other line
  // uncovered: its gaps say nothing of races, and its own check reads only
  // the changed lines.
  if (process.env.AFFECTED === 'true') {
    writeFileSync(join(directory, 'flaky-gaps.json'), JSON.stringify({ partial: true }, null, 1));
    return;
  }
  const gaps = readGaps(directory);
  const base = process.env.FLAKY_BASE || lastHeldCommit();
  const result = { base, gaps: gaps.length, flaky: [], changed: [] };
  if (gaps.length > 0 && base) {
    try {
      git('fetch', '-q', '--depth=1', 'origin', base);
      result.changed = git('diff', '--name-only', base, 'HEAD').split('\n').filter(Boolean);
      result.flaky = flakyGaps(gaps, result.changed);
    } catch (error) {
      result.error = `could not compare with ${base}: ${error.message.split('\n')[0]}`;
    }
  }
  writeFileSync(join(directory, 'flaky-gaps.json'), JSON.stringify(result, null, 1));
  if (gaps.length === 0) return;
  const lines = [`### Flaky coverage`, ''];
  if (result.error || !base) {
    lines.push(`${gaps.length} gap(s); not classified: ${result.error ?? 'no main commit held at 100% was found'}.`);
  } else if (result.flaky.length === 0) {
    lines.push(`${gaps.length} gap(s), all in files changed since ${base.slice(0, 12)}, which main held at 100%.`);
  } else {
    lines.push(`${result.flaky.length} of ${gaps.length} gap(s) are in files unchanged since ${base.slice(0, 12)}, which main held at 100%: covered there, not here, by the same code. A test covers them only some of the time:`, '');
    for (const gap of result.flaky.slice(0, 50)) lines.push(`- ${describeGap(gap)}`);
  }
  summary(lines.join('\n'));
}

/** A run's Self Coverage classification, from its artifact. */
function flakyFromRun(run) {
  const directory = mkdtempSync(join(tmpdir(), 'coverage-flakes-'));
  try {
    gh('run', 'download', String(run), '--repo', repository(), '--name', 'self-coverage-ubuntu-latest', '--dir', directory);
  } catch {
    return null;
  }
  const path = join(directory, 'flaky-gaps.json');
  if (!existsSync(path)) return null;
  const kept = JSON.parse(readFileSync(path, 'utf8'));
  // A partial measurement's failure is a gap on a changed line: the change's.
  if (kept.partial) return { gaps: [{ file: '(a changed line)', line: 0, metric: 'lines' }], flaky: [], base: '' };
  return { gaps: readGaps(directory), flaky: kept.flaky ?? [], base: kept.base };
}

function report(run) {
  const classified = flakyFromRun(run);
  if (!classified || classified.flaky.length === 0) {
    summary(`Run ${run}: no flaky coverage to report.`);
    return;
  }
  const url = `https://github.com/${repository()}/actions/runs/${run}`;
  const body = [COVERAGE_MARKER, '### Flaky coverage on main', '',
    `[Run ${run}](${url}) left ${classified.flaky.length} gap(s) in files unchanged since ${classified.base.slice(0, 12)}, which main held at 100%. A test covers each only some of the time; each needs a test that covers it every time (as #452 did for \`rust_worker.rs\`):`, '',
    ...classified.flaky.slice(0, 50).map((gap) => `- ${describeGap(gap)}`), '',
    `Updated ${new Date().toISOString().slice(0, 16)} UTC.`].join('\n');
  // The open one, never a number: 394, named here once, was closed and its
  // gaps went where no one looked.
  const issue = trackingIssue(repository());
  const comments = JSON.parse(gh('api', `repos/${repository()}/issues/${issue}/comments?per_page=100`));
  const kept = comments.find((comment) => comment.body?.includes(COVERAGE_MARKER));
  if (kept) gh('api', '-X', 'PATCH', `repos/${repository()}/issues/comments/${kept.id}`, '-f', `body=${body}`);
  else gh('api', '-X', 'POST', `repos/${repository()}/issues/${issue}/comments`, '-f', `body=${body}`);
  summary(`Reported ${classified.flaky.length} flaky gap(s) on #${issue}.`);
}

if (import.meta.url === `file://${process.argv[1]}` || process.argv[1]?.endsWith('coverage-flakes.mjs')) {
  const [command, argument] = process.argv.slice(2);
  if (command === 'coverage' && argument) coverage(argument);
  else if (command === 'report' && argument) report(argument);
  else {
    console.error('usage: coverage-flakes.mjs coverage <gaps-dir> | report <run-id>');
    process.exit(2);
  }
}
