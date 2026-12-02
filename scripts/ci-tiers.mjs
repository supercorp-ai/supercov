#!/usr/bin/env node
// The two tiers of CI, and the commit statuses that say a commit passed them.
//
// The fast tier (ci.yml) runs on every push: build, lint and the tests the
// change can affect, in about ten minutes. The slow tier (slow-tier.yml) runs
// Self Coverage, Compatibility, React, Next.js and the release gates on the
// merge queue's commit (a `merge_group` event): the pull request on main as
// main is now, which is what merges. A pull request's own commit has it say
// so as a passing `Slow tier`, except a release pull request's (every push)
// and one given `full-ci`, which run it there too. Each night on main too. Each tier's answer is a commit status, `Fast tier` and
// `Slow tier`, which branch protection requires and publish.yml reads; not a
// check of a job's name, which a run that decided to run nothing (a label's)
// leaves as skipped, and a skipped check counts as passed.
//
//   node scripts/ci-tiers.mjs decide
//     Whether this event runs the slow tier, in full or on the changed lines,
//     as the step outputs run, full and reason. A pull request's commit it
//     does not run on gets `Slow tier` success, "runs in the merge queue".
//     A merge group with the tree of its pull request's head, which passed
//     it in full there, runs nothing and gets success that names that head
//     (`reusedFrom`); the fast tier's plan does the same (ci-affected.mjs).
//   node scripts/ci-tiers.mjs report <context>
//     The status of <context> for SHA, from RESULTS (the `needs` of the job,
//     as JSON): success when every job passed or was not needed, failure
//     when one failed or was cancelled. FULL says whether every test ran:
//     only a status that says "Passed in full" lets a release publish.
//   node scripts/ci-tiers.mjs verify-release [<commit>]
//     Whether the tree of <commit> (HEAD) passed both tiers in full: on that
//     commit, or on another of the same tree (the release pull request's head,
//     when the queue's commit has its tree). Exits 1, naming what is missing, when not.
import { execFileSync } from 'node:child_process';
import { appendFileSync, existsSync, readFileSync } from 'node:fs';

export const FAST = 'Fast tier';
export const SLOW = 'Slow tier';
export const FULL_LABEL = 'full-ci';
// What a status says when every test ran, as a release requires.
export const IN_FULL = 'Passed in full';
// What a pull request's `Slow tier` says: the merge queue runs it. Not "in
// full": a release reads statuses of the commit the queue merged.
export const IN_QUEUE = 'Runs in the merge queue, on the commit it merges';
// Statuses only GitHub Actions posts count: anyone who can push can post one.
const ACTIONS = 'github-actions[bot]';

const isRelease = (pull) => /^Release \d+\.\d+\.\d+/u.test(pull.title ?? '') || /^release\//u.test(pull.head?.ref ?? '');

/**
 * The pull request a merge group was made for: the merge queue names it in
 * the group's branch, `gh-readonly-queue/<base>/pr-<number>-<base sha>`. 0
 * when the name says none.
 */
export const queuedNumber = (payload = {}) => Number(/\/pr-(\d+)-[0-9a-f]+$/u.exec(payload.merge_group?.head_ref ?? '')?.[1] ?? 0);

/**
 * A merge group's event with the pull request it was made for, as
 * `pull_request`: the event names the group's commits and not the pull
 * request, whose title and labels say how its tiers run. Any other event as
 * it is.
 */
export function withQueuedPull(name, payload = {}, fetch = (number) => JSON.parse(gh('api', `repos/${repository()}/pulls/${number}`))) {
  if (name !== 'merge_group' || payload.pull_request) return payload;
  const number = queuedNumber(payload);
  return number > 0 ? { ...payload, pull_request: fetch(number) } : payload;
}

/**
 * The commit whose `context` a merge group's commit reuses: its pull
 * request's head, when the two have one tree (the pull request was up to
 * date with main and the queue held nothing beside it) and the head's newest
 * status for `context` from GitHub Actions says it passed in full. The same
 * tree is the same code, workflows included: running every test on every
 * platform again decides nothing new. '' when there is none, and the tier
 * runs.
 */
export function reusedFrom(context, { tree, head, headTree, statuses = [] }) {
  if (!tree || !head || tree !== headTree) return '';
  const status = statuses.find((each) => each.context === context && each.creator?.login === ACTIONS);
  return status?.state === 'success' && status.description?.startsWith(IN_FULL) ? head : '';
}

/** What a tier reused from `head` says on the merge group's commit. */
export const reusedDescription = (head) => `${IN_FULL} on ${head.slice(0, 12)}, the pull request's head, of this tree`;

/**
 * Whether an event runs the slow tier: {run, full, reason}, and for a pull
 * request event it does not run on, the status to set: success that says the
 * merge queue runs it (`deferred`), pending (`pending`, a release or `full-ci`
 * draft), or none (`quiet`: a label that asks for nothing). `reused`: the
 * commit a merge group reuses the tier from ([`reusedFrom`]), which it says
 * as its own status instead of running.
 */
export function decide(name, payload = {}, reused = '') {
  if (name === 'schedule') return { run: true, full: true, reason: 'the nightly run of main' };
  if (name === 'workflow_dispatch') return { run: true, full: true, reason: 'a run by hand measures in full' };
  const pull = payload.pull_request ?? {};
  const labels = new Set((pull.labels ?? []).map((label) => label.name));
  const release = isRelease(pull);
  const full = release || labels.has(FULL_LABEL);
  // The merge queue's commit: the pull request on main as it is now, which
  // it merges as soon as both tiers pass. It runs what the pull request's own
  // run would: on the changed lines, or in full for a release pull request
  // or `full-ci`.
  if (name === 'merge_group') {
    const number = queuedNumber(payload);
    const group = `the merge queue's group for ${number > 0 ? `#${number}` : 'a pull request'}`;
    if (reused) return { run: false, reused, reason: `${group} has the tree of its head ${reused.slice(0, 12)}, which passed in full: nothing runs again` };
    return { run: true, full, reason: `the merge queue's group for ${number > 0 ? `#${number}` : 'a pull request'}${full ? `, in full (${release ? 'a release pull request' : `the \`${FULL_LABEL}\` label`})` : ', on the changed lines'}` };
  }
  if (name !== 'pull_request') return { run: false, quiet: true, reason: `a ${name} event runs no slow tier` };
  const action = payload.action;
  if (action === 'labeled' && payload.label?.name !== FULL_LABEL) {
    return { run: false, quiet: true, reason: `the label ${payload.label?.name} asks for nothing here` };
  }
  // A release pull request on every push, and `full-ci` when it is added,
  // run it on the pull request as well, in full: a release's native builds
  // and every platform are judged before it is queued.
  const asked = release ? 'a push to a release pull request' : action === 'labeled' ? `the \`${FULL_LABEL}\` label` : '';
  if (asked) {
    if (pull.draft) return { run: false, pending: 'A draft runs the fast tier alone: mark it ready for review to run the slow tier', reason: 'a draft' };
    return { run: true, full: true, reason: `${asked}, in full` };
  }
  // Any other pull request: the merge queue runs it once, on the commit it
  // merges. Running it on the pull request as well took the runners twice,
  // and the slow tiers of every ready pull request starved the queue's runs.
  return { run: false, deferred: IN_QUEUE, reason: 'the merge queue runs it, on the commit it merges' };
}

/**
 * A tier's commit status from its jobs' results: {state, description}.
 * `reused`: the commit whose pass in full the run reused, its jobs skipped.
 */
export function verdict(results, full, reused = '') {
  const failed = Object.entries(results ?? {})
    .filter(([, need]) => need.result === 'failure' || need.result === 'cancelled')
    .map(([job, need]) => `${job} ${need.result === 'cancelled' ? 'was cancelled' : 'failed'}`);
  if (Object.keys(results ?? {}).length === 0) return { state: 'failure', description: 'No job ran' };
  if (failed.length > 0) return { state: 'failure', description: failed.join(', ').slice(0, 140) };
  if (reused) return { state: 'success', description: reusedDescription(reused) };
  return { state: 'success', description: full ? IN_FULL : 'Passed on what the change can affect' };
}

/**
 * Whether one commit's statuses say it passed both tiers in full: the newest
 * status of each context that GitHub Actions posted (the API lists them
 * newest first). Returns what is missing, or [] when nothing is.
 */
export function missing(statuses) {
  const newest = new Map();
  for (const status of statuses) {
    if (status.creator?.login !== ACTIONS) continue;
    if (!newest.has(status.context)) newest.set(status.context, status);
  }
  const gaps = [];
  for (const context of [FAST, SLOW]) {
    const status = newest.get(context);
    if (!status) gaps.push(`no ${context} status`);
    else if (status.state !== 'success') gaps.push(`${context} is ${status.state}`);
    else if (!status.description?.startsWith(IN_FULL)) gaps.push(`${context} passed on part of the tests only`);
  }
  return gaps;
}

/**
 * The run whose status for `context` stands on a commit: the newest one
 * GitHub Actions posted (the API lists them newest first), by the run id in
 * its link, or 0 where there is none.
 */
export function standingRun(statuses, context) {
  const status = statuses.find((each) => each.context === context && each.creator?.login === ACTIONS);
  return Number(/\/actions\/runs\/(\d+)/u.exec(status?.target_url ?? '')?.[1] ?? 0);
}

// ------------------------------------------------------------------ GitHub

const repository = () => process.env.GITHUB_REPOSITORY;
const gh = (...args) => execFileSync('gh', args, { encoding: 'utf8', maxBuffer: 1 << 28 });
const git = (...args) => execFileSync('git', args, { encoding: 'utf8' }).trim();
const runUrl = () => `${process.env.GITHUB_SERVER_URL}/${repository()}/actions/runs/${process.env.GITHUB_RUN_ID}`;

const statusesOf = (sha) => gh('api', '--paginate', `repos/${repository()}/commits/${sha}/statuses?per_page=100`, '--jq', '.[] | @json')
  .split('\n').filter(Boolean).map((line) => JSON.parse(line));
const pause = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);

/**
 * Sets `context` on a commit for this run, unless a newer run has: run ids
 * grow with each run, and the newest run that says anything about a commit
 * is the one that stands. A run cancelled by a newer one (a push, then the
 * `ready` label, seconds apart) posted after it, and left the commit pending
 * where the newer run had said more. A run that is itself cancelled posts
 * nothing. Read again after writing: of two runs writing at once, the newer
 * one writes again, and the older finds it outranked.
 */
function post(sha, context, state, description) {
  const me = Number(process.env.GITHUB_RUN_ID);
  const write = () => gh('api', `repos/${repository()}/statuses/${sha}`, '-f', `state=${state}`, '-f', `context=${context}`,
    '-f', `description=${description.slice(0, 140)}`, '-f', `target_url=${runUrl()}`, '--silent');
  const conclusion = gh('api', `repos/${repository()}/actions/runs/${me}`, '--jq', '.conclusion // ""').trim();
  if (conclusion === 'cancelled') {
    console.log(`${context} on ${sha}: not set, this run was cancelled`);
    return;
  }
  const standing = standingRun(statusesOf(sha), context);
  if (standing > me) {
    console.log(`${context} on ${sha}: not set, run ${standing} is newer and has set it`);
    return;
  }
  write();
  pause(5000);
  if (standingRun(statusesOf(sha), context) < me) write();
  console.log(`${context} on ${sha}: ${state}, ${description}`);
}

/**
 * For a merge group, the commit it reuses `context` from ([`reusedFrom`]),
 * read from GitHub: both trees through the API (a sparse checkout has no
 * history to read them from) and the head's statuses. '' for any other
 * event, and where GitHub cannot say: the tier then runs, as it always did.
 */
export function queueReuse(context, name, payload = {}) {
  const head = payload.pull_request?.head?.sha;
  const sha = process.env.GITHUB_SHA ?? payload.merge_group?.head_sha;
  if (name !== 'merge_group' || !head || !sha) return '';
  try {
    const treeOf = (commit) => gh('api', `repos/${repository()}/commits/${commit}`, '--jq', '.commit.tree.sha').trim();
    return reusedFrom(context, { tree: treeOf(sha), head, headTree: treeOf(head), statuses: statusesOf(head) });
  } catch {
    return '';
  }
}

function output(values) {
  const lines = Object.entries(values).map(([key, value]) => `${key}=${value}`).join('\n');
  if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, `${lines}\n`);
  console.log(lines);
}

function event() {
  const path = process.env.GITHUB_EVENT_PATH;
  return path && existsSync(path) ? JSON.parse(readFileSync(path, 'utf8')) : {};
}

/** The commits whose statuses could stand for `sha`'s tree. */
function candidates(sha) {
  const found = [sha];
  // The pull request this commit came from: its head is what was verified.
  try {
    for (const head of gh('api', `repos/${repository()}/commits/${sha}/pulls`, '--jq', '.[].head.sha').split('\n')) if (head) found.push(head);
  } catch {
    // None, or none the API knows of: the other candidates still count.
  }
  // Every commit the slow tier ran on lately, a release pull request's among them.
  try {
    for (const head of gh('run', 'list', '--repo', repository(), '--workflow', 'slow-tier.yml', '--limit', '60', '--json', 'headSha', '--jq', '.[].headSha').split('\n')) if (head) found.push(head);
  } catch {
    // The slow tier has not run yet.
  }
  return [...new Set(found)];
}

if (import.meta.url === `file://${process.argv[1]}` || process.argv[1]?.endsWith('ci-tiers.mjs')) {
  const [command, ...rest] = process.argv.slice(2);
  if (command === 'decide') {
    const name = process.env.GITHUB_EVENT_NAME;
    const payload = withQueuedPull(name, event());
    const decision = decide(name, payload, queueReuse(SLOW, name, payload));
    // A merge group's commit is the event's, not the head of the pull
    // request it was made for.
    const sha = name === 'merge_group' ? process.env.GITHUB_SHA : (payload.pull_request?.head?.sha ?? process.env.GITHUB_SHA);
    // Each night measures main again, but for Self Coverage when this commit
    // has a map already: Self Coverage's own schedule (every three hours) or
    // an older push measured it, and the map it keeps is the measurement.
    let selfCoverage = decision.run;
    if (process.env.GITHUB_EVENT_NAME === 'schedule') {
      const measured = gh('run', 'list', '--repo', repository(), '--workflow', 'self-coverage.yml', '--commit', sha,
        '--status', 'success', '--limit', '20', '--json', 'event',
        '--jq', '[.[] | select(.event == "schedule" or .event == "push")] | length').trim();
      if (measured !== '0') selfCoverage = false;
    }
    if (decision.pending) post(sha, SLOW, 'pending', decision.pending);
    if (decision.deferred) post(sha, SLOW, 'success', decision.deferred);
    if (decision.reused) post(sha, SLOW, 'success', reusedDescription(decision.reused));
    if (decision.run) post(sha, SLOW, 'pending', `Running: ${decision.reason}`);
    output({ run: decision.run, full: Boolean(decision.full), 'self-coverage': selfCoverage, sha });
    if (process.env.GITHUB_STEP_SUMMARY) {
      appendFileSync(process.env.GITHUB_STEP_SUMMARY, `### Slow tier\n\n${decision.run ? 'Runs' : 'Does not run'}: ${decision.reason}.${selfCoverage || !decision.run ? '' : ' Self Coverage measured this commit on its push already.'}\n`);
    }
  } else if (command === 'report') {
    const [context] = rest;
    const results = JSON.parse(process.env.RESULTS || '{}');
    // REUSED: the commit the run's plan reused this tier from, its jobs skipped.
    const { state, description } = verdict(results, process.env.FULL === 'true', process.env.REUSED ?? '');
    post(process.env.SHA, context, state, description);
    process.exit(state === 'success' ? 0 : 1);
  } else if (command === 'verify-release') {
    const commit = rest[0] ?? 'HEAD';
    const sha = git('rev-parse', commit);
    const tree = git('rev-parse', `${sha}^{tree}`);
    const tried = [];
    for (const candidate of candidates(sha)) {
      try {
        git('cat-file', '-e', `${candidate}^{commit}`);
      } catch {
        try {
          git('fetch', '-q', 'origin', candidate);
        } catch {
          continue;
        }
      }
      if (git('rev-parse', `${candidate}^{tree}`) !== tree) continue;
      const statuses = statusesOf(candidate);
      const gaps = missing(statuses);
      if (gaps.length === 0) {
        console.log(`Tree ${tree} passed both tiers in full on ${candidate}.`);
        process.exit(0);
      }
      tried.push(`${candidate}: ${gaps.join('; ')}`);
    }
    console.error(`Tree ${tree} of ${sha} has not passed both tiers in full on any commit of that tree, so it is not published.`);
    for (const line of tried) console.error(`  ${line}`);
    if (tried.length === 0) console.error('  No commit of this tree has a status from either tier.');
    console.error('Run both tiers on it: gh workflow run ci.yml --ref main && gh workflow run slow-tier.yml --ref main');
    process.exit(1);
  } else {
    console.error('usage: ci-tiers.mjs decide | report <context> | verify-release [<commit>]');
    process.exit(2);
  }
}
