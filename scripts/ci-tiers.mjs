#!/usr/bin/env node
// The two tiers of CI, and the commit statuses that say a commit passed them.
//
// The fast tier (ci.yml) runs on every push to a pull request: build, lint
// and the tests the change can affect, in about ten minutes; a pull request
// merges once it passes. Both tiers then run in full on main, on each push
// (a newer push replaces the run of the one before, so a burst of merges is
// checked once, together), and each night. The slow tier (slow-tier.yml)
// runs Self Coverage, Compatibility, React, Next.js and the release gates;
// on a pull request only every push to a release pull request and one given
// `full-ci` run it. A ready pull request that changes engine code (crates/)
// runs Self Coverage alone, on the tests the change can affect, its changed
// lines held to 100%. Any other pull request's commit has it say so as a
// passing `Slow tier`. Each tier's answer is a commit status, `Fast tier` and
// `Slow tier`, which branch protection requires and publish.yml reads; not a
// check of a job's name, which a run that decided to run nothing (a label's)
// leaves as skipped, and a skipped check counts as passed.
//
//   node scripts/ci-tiers.mjs decide
//     Whether this event runs the slow tier, in full or on the changed lines,
//     as the step outputs run, full and reason. A pull request's commit it
//     does not run on gets `Slow tier` success, "runs on main". A push to
//     main with the tree of the pull request it merged, whose head passed it
//     in full (a release pull request up to date with main), runs nothing
//     and gets success that names that head (`reusedFrom`); the fast tier's
//     plan does the same (ci-affected.mjs).
//   node scripts/ci-tiers.mjs report <context>
//     The status of <context> for SHA, from RESULTS (the `needs` of the job,
//     as JSON): success when every job passed or was not needed, failure
//     when one failed or was cancelled. FULL says whether every test ran:
//     only a status that says "Passed in full" lets a release publish.
//   node scripts/ci-tiers.mjs maps [<commit>]
//     Run IDs and commits of main's full Linux maps, newest first. With a
//     commit, only that commit's maps can satisfy a scheduled measurement.
//   node scripts/ci-tiers.mjs verify-release [<commit>]
//     Whether the tree of <commit> (HEAD) passed both tiers in full: on that
//     commit, or on another of the same tree (the release pull request's head,
//     when the merge has its tree). Exits 1, naming what is missing, when not.
import { execFileSync } from 'node:child_process';
import { appendFileSync, existsSync, readFileSync } from 'node:fs';

export const FAST = 'Fast tier';
export const SLOW = 'Slow tier';
export const FULL_LABEL = 'full-ci';
// What a status says when every test ran, as a release requires.
export const IN_FULL = 'Passed in full';
// What a pull request's `Slow tier` says: main runs it, after the merge. Not
// "in full": a release reads statuses of the commit it publishes.
export const ON_MAIN = 'Runs on main, after the merge';
// Statuses only GitHub Actions posts count: anyone who can push can post one.
const ACTIONS = 'github-actions[bot]';

// The pull request events that measure an engine change: what a push or
// marking it ready brings. A label asks for nothing new of the code.
const ENGINE_ACTIONS = new Set(['opened', 'synchronize', 'reopened', 'ready_for_review']);

/** Whether a pull request's changed files include engine code: Rust under crates/. */
export const isEngine = (files) => files.some((file) => file.startsWith('crates/'));

const isRelease = (pull) => /^Release \d+\.\d+\.\d+/u.test(pull.title ?? '') || /^release\//u.test(pull.head?.ref ?? '');

/**
 * The commit whose `context` a push to main reuses: the head of the pull
 * request it merged, when the two have one tree (the pull request was up to
 * date with main, as a release pull request is) and the head's newest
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

/**
 * Whether a release pull request changes only what a release changes, over
 * the commit of main it was cut from (`files`: GitHub's compare of the two):
 * the changelog and the README, changelog fragments removed, the compatibility
 * corpus's recordings of the new release added (the fast tier's `compat`
 * tests read them), and elsewhere only lines whose one change is the version,
 * `from` to `to`. '' when it does; otherwise the first file that is more.
 */
export function beyondRelease(files, from, to) {
  if (!from || !to || from === to || files.length === 0) return 'no version bump';
  for (const file of files) {
    const path = file.filename;
    if (path === 'CHANGELOG.md' || path === 'README.md') continue;
    if (path.startsWith('changelog.d/') && file.status === 'removed') continue;
    if (path.startsWith('tests/compat/runs/') && path.split('/')[4] === to && file.status === 'added') continue;
    if (file.status !== 'modified' || !file.patch) return path;
    const lines = file.patch.split('\n');
    const removed = lines.filter((line) => line.startsWith('-')).map((line) => line.slice(1));
    const added = lines.filter((line) => line.startsWith('+')).map((line) => line.slice(1));
    if (removed.length === 0 || removed.length !== added.length) return path;
    if (removed.some((line, index) => line === added[index] || line.replaceAll(from, to) !== added[index])) return path;
  }
  return '';
}

/** What a release pull request's tier says when it reused `base`'s pass. */
export const releasedDescription = (base) => `${IN_FULL}: release files only over ${base.slice(0, 12)}, which passed in full; its release gates ran here`;

/** What a tier reused from `head` says on the merged commit. */
export const reusedDescription = (head) => `${IN_FULL} on ${head.slice(0, 12)}, the pull request's head, of this tree`;

/**
 * Whether an event runs the slow tier: {run, full, reason}, and for a pull
 * request event it does not run on, the status to set: success that says
 * main runs it (`deferred`), pending (`pending`, a release or `full-ci`
 * draft), or none (`quiet`: a label that asks for nothing). `reused`: the
 * commit a push to main reuses the tier from ([`reusedFrom`]), which it says
 * as its own status instead of running. `engine`: the pull request changes
 * engine code ([`isEngine`]), which runs Self Coverage alone
 * (`selfCoverageOnly`) on the change.
 */
export function decide(name, payload = {}, reused = '', released = '', engine = false) {
  if (name === 'schedule') return { run: true, full: true, reason: 'the nightly run of main' };
  if (name === 'workflow_dispatch') return { run: true, full: true, reason: 'a run by hand measures in full' };
  const pull = payload.pull_request ?? {};
  const labels = new Set((pull.labels ?? []).map((label) => label.name));
  const release = isRelease(pull);
  const full = release || labels.has(FULL_LABEL);
  // A push to main: what merged, with whatever merged beside it, in full.
  // A merge with the tree of its pull request's head, which passed in full
  // there, runs nothing again.
  if (name === 'push') {
    if (reused) return { run: false, reused, reason: `the merge has the tree of its pull request's head ${reused.slice(0, 12)}, which passed in full: nothing runs again` };
    return { run: true, full: true, reason: 'a push to main, in full: what merged, with whatever merged beside it' };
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
    // Cut from a commit of main that passed both tiers in full, and changing
    // only what a release changes: the same code, measured there. Only the
    // release gates (native builds and packages of the new version) run.
    if (release && released) return { run: true, full: true, released, reason: `a release pull request that changes only release files over ${released.slice(0, 12)}, which passed both tiers in full: only its release gates run` };
    return { run: true, full: true, reason: `${asked}, in full` };
  }
  // A change to engine code (`engine`: it changes a file under crates/) is
  // measured by Self Coverage before it merges, on the tests it can affect,
  // its changed lines held to 100%; the rest runs on main. With every
  // engine pull request left to main, 381 gaps reached 4.35.0's release
  // pull request before anything stopped on them.
  if (engine && ENGINE_ACTIONS.has(action)) {
    if (pull.draft) return { run: false, pending: 'A draft runs the fast tier alone: mark it ready for review to measure Self Coverage on the engine lines it changes', reason: 'a draft' };
    return { run: true, full: false, selfCoverageOnly: true, reason: 'a change to engine code: Self Coverage holds the lines it changes to 100%, the rest runs on main after the merge' };
  }
  // Any other pull request: main runs it, in full, once it merges. Running
  // it on every pull request as well took the runners twice.
  return { run: false, deferred: ON_MAIN, reason: 'main runs it, in full, after the merge' };
}

/**
 * A tier's commit status from its jobs' results: {state, description}.
 * `reused`: the commit whose pass in full the run reused, its jobs skipped.
 */
export function verdict(results, full, reused = '', released = '') {
  const failed = Object.entries(results ?? {})
    .filter(([, need]) => need.result === 'failure' || need.result === 'cancelled')
    .map(([job, need]) => `${job} ${need.result === 'cancelled' ? 'was cancelled' : 'failed'}`);
  if (Object.keys(results ?? {}).length === 0) return { state: 'failure', description: 'No job ran' };
  if (failed.length > 0) return { state: 'failure', description: failed.join(', ').slice(0, 140) };
  if (reused) return { state: 'success', description: reusedDescription(reused) };
  if (released) return { state: 'success', description: releasedDescription(released) };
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

/**
 * Whether `gh` failed on the way to GitHub or at GitHub's end, and the same
 * call may pass: a request that timed out failed a whole tier's plan
 * (2026-12-23). What GitHub answered (a 404, a 403) stays its answer.
 */
export function transient(message) {
  return /HTTP 5\d\d|timeout|timed out|connection (?:reset|refused)|unexpected EOF|TLS handshake|no such host/iu.test(message);
}

/** `call`, again after each of `waits` (ms) while it fails that way. */
export function again(call, waits = [2000, 10_000]) {
  for (const wait of waits) {
    try {
      return call();
    } catch (error) {
      if (!transient(`${error.stderr ?? ''}${error.message}`)) throw error;
      pause(wait);
    }
  }
  return call();
}

const gh = (...args) => again(() => execFileSync('gh', args, { encoding: 'utf8', maxBuffer: 1 << 28 }));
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
 * For a push to main, the commit it reuses `context` from ([`reusedFrom`]):
 * the head of the pull request it merged, read from GitHub with both trees
 * (a sparse checkout has no history to read them from) and the head's
 * statuses. '' for any other event, and where GitHub cannot say: the tier
 * then runs, as it always did.
 */
export function mainReuse(context, name) {
  const sha = process.env.GITHUB_SHA;
  if (name !== 'push' || !sha) return '';
  try {
    const head = gh('api', `repos/${repository()}/commits/${sha}/pulls`, '--jq', '[.[] | select(.merged_at != null)][0].head.sha // ""').trim();
    if (!head) return '';
    const treeOf = (commit) => gh('api', `repos/${repository()}/commits/${commit}`, '--jq', '.commit.tree.sha').trim();
    return reusedFrom(context, { tree: treeOf(sha), head, headTree: treeOf(head), statuses: statusesOf(head) });
  } catch {
    return '';
  }
}

/**
 * For a release pull request, the commit of main it was cut from, when it
 * passed both tiers in full and the pull request changes only release files
 * over it ([`beyondRelease`]). '' otherwise, and where GitHub cannot say: the
 * tier then runs in full, as it always did.
 */
export function releaseReuse(payload) {
  const pull = payload.pull_request;
  if (!pull || !isRelease(pull) || pull.draft) return '';
  try {
    const compare = JSON.parse(gh('api', `repos/${repository()}/compare/${pull.base.sha}...${pull.head.sha}`));
    const base = compare.merge_base_commit?.sha;
    // GitHub lists 300 files at most: a longer list is not all of it.
    if (!base || !Array.isArray(compare.files) || compare.files.length >= 300) return '';
    if (missing(statusesOf(base)).length > 0) return '';
    const version = (sha) => JSON.parse(gh('api', `repos/${repository()}/contents/package.json?ref=${sha}`, '-H', 'Accept: application/vnd.github.raw')).version;
    const more = beyondRelease(compare.files, version(base), version(pull.head.sha));
    if (more) console.log(`Not release files only over ${base.slice(0, 12)}: ${more}`);
    return more ? '' : base;
  } catch {
    return '';
  }
}

/**
 * Whether a pull request changes engine code ([`isEngine`]), from GitHub's
 * list of its files. Where GitHub cannot say, it does: a measurement too
 * many is better than a gap that reaches main.
 */
export function engineChange(payload) {
  const pull = payload.pull_request;
  if (!pull?.number) return false;
  try {
    const files = gh('api', '--paginate', `repos/${repository()}/pulls/${pull.number}/files?per_page=100`, '--jq', '.[].filename').split('\n').filter(Boolean);
    return isEngine(files);
  } catch {
    return true;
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

/**
 * Main's full Linux measurement publishes affected-map. A push publishes it
 * under the slow tier that called Self Coverage. A scheduled run that found
 * a map and skipped measurement also passed, but kept no artifact of its own.
 * Only these two workflows on main may supply the binary the planner runs.
 */
export function coverageMaps(sha = '', call = gh) {
  try {
    const repo = repository();
    const available = JSON.parse(call('api', `repos/${repo}/actions/artifacts?name=affected-map&per_page=60`));
    const maps = new Map();
    for (const artifact of available.artifacts) {
      const run = artifact.workflow_run;
      if (artifact.name !== 'affected-map' || artifact.expired !== false || !(artifact.size_in_bytes > 0)) continue;
      if (run?.head_branch !== 'main' || !run.repository_id || run.repository_id !== run.head_repository_id) continue;
      if (!sha || sha === run.head_sha) maps.set(run.id, run.head_sha);
    }
    if (!maps.size) return [];
    const kept = [];
    for (const workflow of ['self-coverage.yml', 'slow-tier.yml']) {
      const runs = JSON.parse(call('run', 'list', '--repo', repo, '--workflow', workflow, '--branch', 'main',
        '--limit', '60', '--json', 'databaseId,event,headSha,headBranch,attempt,conclusion'));
      for (const run of runs) {
        const { databaseId: id, headSha: head } = run;
        // An older attempt of a rerun could have kept the artifact.
        if (run.headBranch !== 'main' || run.attempt !== 1 || !head || maps.get(id) !== head) continue;
        if (!['push', 'schedule', 'workflow_dispatch'].includes(run.event)) continue;
        if (run.conclusion !== 'success') {
          // Compatibility suites may outlast the measurement by an hour.
          // An upload alone cannot certify that the merge job passed.
          if (run.conclusion || workflow !== 'slow-tier.yml') continue;
          const jobs = call('api', '--paginate', `repos/${repo}/actions/runs/${id}/jobs?per_page=100`,
            '--jq', '.jobs[] | select(.conclusion == "success") | .name').split('\n');
          if (!jobs.includes('self-coverage / Merge ubuntu-latest') || !jobs.includes('self-coverage / measured')) continue;
        }
        kept.push({ id, head });
      }
    }
    return kept.sort((a, b) => b.id - a.id);
  } catch {
    // When the map cannot be verified, measure in full.
    return [];
  }
}

if (import.meta.url === `file://${process.argv[1]}` || process.argv[1]?.endsWith('ci-tiers.mjs')) {
  const [command, ...rest] = process.argv.slice(2);
  if (command === 'maps') {
    for (const { id, head } of coverageMaps(rest[0])) console.log(id, head);
  } else if (command === 'decide') {
    const name = process.env.GITHUB_EVENT_NAME;
    const payload = event();
    const decision = decide(name, payload, mainReuse(SLOW, name), releaseReuse(payload), engineChange(payload));
    // A pull request's head, or main's commit.
    const sha = payload.pull_request?.head?.sha ?? process.env.GITHUB_SHA;
    // Only the scheduled run may reuse a measurement of this exact commit.
    const measured = name === 'schedule' && sha && coverageMaps(sha).length > 0;
    const selfCoverage = decision.run && !decision.released && !measured;
    if (decision.pending) post(sha, SLOW, 'pending', decision.pending);
    if (decision.deferred) post(sha, SLOW, 'success', decision.deferred);
    if (decision.reused) post(sha, SLOW, 'success', reusedDescription(decision.reused));
    if (decision.run) post(sha, SLOW, 'pending', `Running: ${decision.reason}`);
    output({ run: decision.run, full: Boolean(decision.full), 'self-coverage': selfCoverage, 'self-coverage-only': Boolean(decision.selfCoverageOnly), released: decision.released ?? '', sha });
    if (process.env.GITHUB_STEP_SUMMARY) {
      appendFileSync(process.env.GITHUB_STEP_SUMMARY, `### Slow tier\n\n${decision.run ? 'Runs' : 'Does not run'}: ${decision.reason}.${selfCoverage || !decision.run ? '' : ' Self Coverage already measured this commit.'}\n`);
    }
  } else if (command === 'report') {
    const [context] = rest;
    const results = JSON.parse(process.env.RESULTS || '{}');
    // REUSED: the commit the run's plan reused this tier from, its jobs skipped.
    // RELEASED: the commit of main a release pull request reused the tier from.
    const { state, description } = verdict(results, process.env.FULL === 'true', process.env.REUSED ?? '', process.env.RELEASED ?? '');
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
    console.error('usage: ci-tiers.mjs maps [<commit>] | decide | report <context> | verify-release [<commit>]');
    process.exit(2);
  }
}
