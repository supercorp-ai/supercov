// What the merge queue lost to failures that were not the change's own, and
// what to do about them.
//
//   node scripts/queue-flakes.mjs coverage <gaps-dir>
//     In Self Coverage's merge job, after the slices merge: the gaps left in
//     files no commit has changed since the last main commit Self Coverage
//     held at 100%. They were covered there and are not here, with the same
//     code: coverage that depends on a race, not on the change. Writes
//     <gaps-dir>/flaky-gaps.json and says so in the step summary.
//
//   node scripts/queue-flakes.mjs report <run-id>
//     For a Self Coverage or Slow tier run on main that failed: its flaky
//     gaps, kept in one comment on the flaky-test census (issue 394), so a
//     race that covers a line only some of the time is fixed before it
//     drops a pull request from the merge queue.
//
//   node scripts/queue-flakes.mjs requeue <pull-request>
//     When the merge queue drops a pull request: whether every failed job of
//     its group failed for a reason that is not the change's own, and if so,
//     the pull request queued again, once for its head. A failure is not the
//     change's own when it is a download (the job's warning says so), flaky
//     coverage (above) in files the pull request does not change, or a test
//     that passed on the pull request's own CI or on main's. Anything else
//     leaves it out of the queue. Either way the pull request is told why.
//
// The commands use the `gh` CLI (GH_TOKEN). The decisions are the exported
// functions, tested in tests/release/queue-flakes.test.mjs.
import { execFileSync } from 'node:child_process';
import { appendFileSync, existsSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

/** The census of flaky tests, where flaky coverage is reported too. */
export const CENSUS = 394;
/** What marks the one comment this keeps on the census. */
export const COVERAGE_MARKER = '<!-- supercov:flaky-coverage -->';
/** What marks a pull request as queued again for a head: once per head. */
export const requeueMarker = (head) => `<!-- supercov:requeued ${head} -->`;
/** The warning a job leaves when a download failed it (the stop-on-failure step). */
export const DOWNLOAD_WARNING = 'failed on a download';
/** Jobs that only gather others' verdicts: their failure is the others'. */
const GATHERING = [/^Fast tier$/u, /^Slow tier$/u, /(^|\/ )measured$/u];
const METRICS = ['lines', 'branches', 'mcdc'];

/** How recently a group must have failed for its drop to be the failure's. */
export const RECENT_MINUTES = 15;
export const recentFailure = (failedAt, now) => failedAt > 0 && now - failedAt <= RECENT_MINUTES * 60_000;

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

/** The tests a nextest log says failed (on every try) and passed. */
export function nextestOutcomes(log) {
  const failed = new Set();
  const passed = new Set();
  for (const raw of log.split('\n')) {
    // eslint-disable-next-line no-control-regex
    const line = raw.replace(/\u001b\[[0-9;]*m/gu, '');
    const match = /\b(?:TRY \d+ )?(PASS|FAIL|FLAKY \d+\/\d+) \[[^\]]*\] \([^)]*\) (\S+) (\S+)\s*$/u.exec(line);
    if (!match) continue;
    const name = `${match[2]} ${match[3]}`;
    if (match[1] === 'PASS' || match[1].startsWith('FLAKY')) passed.add(name);
    else failed.add(name);
  }
  // A test that failed a try and then passed is not a failure of the job.
  for (const name of passed) failed.delete(name);
  return { failed: [...failed], passed: [...passed] };
}

/**
 * Whether a dropped pull request goes back into the queue: every failed job
 * (other than those that gather verdicts) failed for a reason that is not
 * the change's own. Each job is `{ name, warnings, tests, flakyCoverage }`:
 * the warnings on it, the tests it failed (null where it is not a test
 * job), and for a Self Coverage merge, its gaps' classification. `files`
 * are the pull request's changed files; `passedElsewhere` the tests that
 * passed on its own CI or on main's.
 */
export function decideRequeue({ jobs, files, passedElsewhere }) {
  const changed = new Set(files);
  const reasons = [];
  const blockers = [];
  const failed = jobs.filter((job) => !GATHERING.some((pattern) => pattern.test(job.name)));
  if (failed.length === 0) return { requeue: false, reasons, blockers: ['no failed job to read'] };
  for (const job of failed) {
    if ((job.warnings ?? []).some((warning) => warning.includes(DOWNLOAD_WARNING))) {
      reasons.push(`${job.name}: a download failed`);
    } else if (job.flakyCoverage) {
      const { gaps, flaky } = job.flakyCoverage;
      const ownFiles = gaps.filter((gap) => changed.has(gap.file));
      if (gaps.length > 0 && flaky.length === gaps.length && ownFiles.length === 0) {
        reasons.push(`${job.name}: ${gaps.length} gap(s), all in files unchanged since main last held 100% (${gaps.slice(0, 3).map(describeGap).join(', ')})`);
      } else {
        blockers.push(`${job.name}: ${gaps.length - flaky.length + ownFiles.length} gap(s) the change may have made`);
      }
    } else if (Array.isArray(job.tests) && job.tests.length > 0) {
      const unproven = job.tests.filter((test) => !passedElsewhere.has(test));
      if (unproven.length === 0) reasons.push(`${job.name}: ${job.tests.join(', ')} failed here and passed on the pull request's CI or main's`);
      else blockers.push(`${job.name}: ${unproven.join(', ')} failed and did not pass on the pull request's CI or main's`);
    } else {
      blockers.push(`${job.name}: failed for a reason this does not read`);
    }
  }
  return { requeue: blockers.length === 0, reasons, blockers };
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
  const directory = mkdtempSync(join(tmpdir(), 'queue-flakes-'));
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
  const comments = JSON.parse(gh('api', `repos/${repository()}/issues/${CENSUS}/comments?per_page=100`));
  const kept = comments.find((comment) => comment.body?.includes(COVERAGE_MARKER));
  if (kept) gh('api', '-X', 'PATCH', `repos/${repository()}/issues/comments/${kept.id}`, '-f', `body=${body}`);
  else gh('api', '-X', 'POST', `repos/${repository()}/issues/${CENSUS}/comments`, '-f', `body=${body}`);
  summary(`Reported ${classified.flaky.length} flaky gap(s) on #${CENSUS}.`);
}

/** The tests a job's log names as failed and passed. */
function jobOutcomes(job) {
  try {
    return nextestOutcomes(gh('api', `repos/${repository()}/actions/jobs/${job}/logs`));
  } catch {
    return { failed: [], passed: [] };
  }
}

/** Every test that passed in a run's jobs. */
function passedIn(run) {
  const passed = new Set();
  if (!run) return passed;
  const jobs = JSON.parse(gh('api', `repos/${repository()}/actions/runs/${run}/jobs?per_page=100`, '--jq', '[.jobs[] | select(.name | startswith("check")) | .id]'));
  for (const job of jobs) for (const name of jobOutcomes(job).passed) passed.add(name);
  return passed;
}

function requeue(number) {
  const pull = JSON.parse(gh('pr', 'view', String(number), '--repo', repository(), '--json', 'id,headRefOid,state,files,comments'));
  const say = (text) => {
    gh('pr', 'comment', String(number), '--repo', repository(), '--body', text);
    summary(text);
  };
  if (pull.state !== 'OPEN') return summary(`#${number} is ${pull.state}: nothing to do.`);
  const head = pull.headRefOid;
  if (pull.comments.some((comment) => comment.body?.includes(requeueMarker(head)))) {
    return say(`Dropped from the merge queue again; it was queued again once for ${head.slice(0, 12)} already, so it stays out. The failed checks say why.`);
  }
  // The group the queue dropped it for: its newest merge-group commit.
  const runs = JSON.parse(gh('api', `repos/${repository()}/actions/runs?event=merge_group&per_page=100`,
    '--jq', `[.workflow_runs[] | select(.head_branch | startswith("gh-readonly-queue/main/pr-${number}-")) | {id, head_sha, name, conclusion, updated_at}]`));
  if (runs.length === 0) return summary(`#${number}: no merge-group run found; not queued again.`);
  const group = runs[0].head_sha;
  const failedRuns = runs.filter((run) => run.head_sha === group && run.conclusion === 'failure');
  // Dropped for a failure only if its group failed just now: one taken out
  // by hand is left out, whatever its last group did.
  const lastFailure = Math.max(0, ...failedRuns.map((run) => Date.parse(run.updated_at)));
  if (!recentFailure(lastFailure, Date.now())) return summary(`#${number}: its group did not fail in the last ${RECENT_MINUTES} minutes; taken out by hand, not queued again.`);
  const jobs = [];
  for (const run of failedRuns) {
    const listed = JSON.parse(gh('api', `repos/${repository()}/actions/runs/${run.id}/jobs?per_page=100`,
      '--jq', '[.jobs[] | select(.conclusion == "failure") | {id, name, check_run_url}]'));
    for (const job of listed) {
      const annotations = JSON.parse(gh('api', `repos/${repository()}/check-runs/${job.id}/annotations`, '--jq', '[.[] | .title + " " + .message]'));
      const entry = { name: job.name, warnings: annotations, tests: null, flakyCoverage: null };
      if (/self-coverage \/ Merge/u.test(job.name)) entry.flakyCoverage = flakyFromRun(run.id) ?? { gaps: [{ file: '(unread)' }], flaky: [] };
      else if (/^check \(/u.test(job.name)) entry.tests = jobOutcomes(job.id).failed;
      jobs.push(entry);
    }
  }
  // Where the failed tests may have passed: the pull request's own CI on its
  // head, and main's newest CI on a push.
  const anyTests = jobs.some((job) => Array.isArray(job.tests) && job.tests.length > 0);
  const passedElsewhere = new Set();
  if (anyTests) {
    const own = gh('run', 'list', '--repo', repository(), '--workflow', 'ci.yml', '--commit', head, '--limit', '1', '--json', 'databaseId', '--jq', '.[0].databaseId // empty').trim();
    const main = gh('run', 'list', '--repo', repository(), '--workflow', 'ci.yml', '--branch', 'main', '--event', 'push', '--limit', '1', '--json', 'databaseId', '--jq', '.[0].databaseId // empty').trim();
    for (const run of [own, main]) for (const name of passedIn(run)) passedElsewhere.add(name);
  }
  const decision = decideRequeue({ jobs, files: pull.files.map((file) => file.path), passedElsewhere });
  if (!decision.requeue) {
    return say(['Dropped from the merge queue, and not queued again: a failure may be the change\'s own.', '',
      ...decision.blockers.map((line) => `- ${line}`),
      ...(decision.reasons.length ? ['', 'Not the change\'s own:', ...decision.reasons.map((line) => `- ${line}`)] : [])].join('\n'));
  }
  gh('api', 'graphql', '-f', `query=mutation { enqueuePullRequest(input: {pullRequestId: "${pull.id}"}) { mergeQueueEntry { position } } }`);
  say([requeueMarker(head), `Queued again (once for ${head.slice(0, 12)}): every failure of its merge group was not the change's own.`, '',
    ...decision.reasons.map((line) => `- ${line}`)].join('\n'));
}

if (import.meta.url === `file://${process.argv[1]}` || process.argv[1]?.endsWith('queue-flakes.mjs')) {
  const [command, argument] = process.argv.slice(2);
  if (command === 'coverage' && argument) coverage(argument);
  else if (command === 'report' && argument) report(argument);
  else if (command === 'requeue' && argument) requeue(argument);
  else {
    console.error('usage: queue-flakes.mjs coverage <gaps-dir> | report <run-id> | requeue <pull-request>');
    process.exit(2);
  }
}
