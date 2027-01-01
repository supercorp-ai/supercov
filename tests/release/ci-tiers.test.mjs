// The two tiers: when the slow tier runs, the status each tier posts, and
// what a release requires of the statuses of its tree.
import assert from 'node:assert/strict';
import test from 'node:test';
import { again, beyondRelease, coverageMaps, decide, IN_FULL, isEngine, ON_MAIN, missing, transient, verdict } from '../../scripts/ci-tiers.mjs';

const pull = (fields = {}) => ({ title: 'Measure the thing', head: { ref: 'feature/x', sha: 'abc' }, labels: [], draft: false, ...fields });

test('a pull request leaves the slow tier to main, after the merge, and says so as a passing status', () => {
  for (const action of ['opened', 'synchronize', 'reopened', 'ready_for_review']) {
    const decided = decide('pull_request', { action, pull_request: pull({ labels: [{ name: 'ready' }] }) });
    assert.deepEqual([decided.run, decided.deferred, decided.pending], [false, ON_MAIN, undefined]);
  }
  // A draft says the same.
  assert.equal(decide('pull_request', { action: 'synchronize', pull_request: pull({ draft: true }) }).deferred, ON_MAIN);
  // It is not "in full": a release reads the statuses of the commit it publishes.
  assert.equal(ON_MAIN.startsWith(IN_FULL), false);
  // The ready label, or any label but full-ci, asks for nothing and leaves the commit as it is.
  for (const name of ['ready', 'documentation']) {
    const labelled = decide('pull_request', { action: 'labeled', label: { name }, pull_request: pull({ labels: [{ name }] }) });
    assert.deepEqual([labelled.run, labelled.quiet, labelled.deferred, labelled.pending], [false, true, undefined, undefined]);
  }
});

test('full-ci and a release pull request run it on the pull request as well, in full; main on each push and each night', () => {
  const everything = decide('pull_request', { action: 'labeled', label: { name: 'full-ci' }, pull_request: pull({ labels: [{ name: 'full-ci' }] }) });
  assert.deepEqual([everything.run, everything.full], [true, true]);
  // A later push to a full-ci pull request leaves it to main, which runs it in full after the merge.
  assert.equal(decide('pull_request', { action: 'synchronize', pull_request: pull({ labels: [{ name: 'full-ci' }] }) }).deferred, ON_MAIN);
  for (const fields of [{ title: 'Release 4.30.0' }, { head: { ref: 'release/4.30.0', sha: 'abc' } }]) {
    const release = decide('pull_request', { action: 'synchronize', pull_request: pull(fields) });
    assert.deepEqual([release.run, release.full], [true, true]);
  }
  const draft = decide('pull_request', { action: 'labeled', label: { name: 'full-ci' }, pull_request: pull({ draft: true, labels: [{ name: 'full-ci' }] }) });
  assert.equal(draft.run, false);
  assert.match(draft.pending, /draft/u);
  assert.deepEqual([decide('schedule').run, decide('schedule').full], [true, true]);
  assert.deepEqual([decide('workflow_dispatch').run, decide('workflow_dispatch').full], [true, true]);
  assert.deepEqual([decide('push').run, decide('push').full], [true, true]);
});

test('a ready pull request that changes engine code runs Self Coverage alone, on the change; a draft waits until it is ready', () => {
  for (const action of ['opened', 'synchronize', 'reopened', 'ready_for_review']) {
    const decided = decide('pull_request', { action, pull_request: pull() }, '', '', true);
    assert.deepEqual([decided.run, decided.full, decided.selfCoverageOnly, decided.deferred], [true, false, true, undefined]);
  }
  const draft = decide('pull_request', { action: 'synchronize', pull_request: pull({ draft: true }) }, '', '', true);
  assert.equal(draft.run, false);
  assert.match(draft.pending, /ready for review/u);
  // A label asks for nothing new of the code.
  assert.equal(decide('pull_request', { action: 'labeled', label: { name: 'ready' }, pull_request: pull() }, '', '', true).quiet, true);
  // full-ci and a release still run everything, in full.
  const everything = decide('pull_request', { action: 'labeled', label: { name: 'full-ci' }, pull_request: pull({ labels: [{ name: 'full-ci' }] }) }, '', '', true);
  assert.deepEqual([everything.run, everything.full, everything.selfCoverageOnly], [true, true, undefined]);
  assert.equal(decide('pull_request', { action: 'synchronize', pull_request: pull({ title: 'Release 4.36.0' }) }, '', '', true).full, true);
  // What passes is not "in full": a release still needs main's run.
  assert.equal(verdict({ decide: { result: 'success' }, 'self-coverage': { result: 'success' }, compatibility: { result: 'skipped' } }, false).description.startsWith(IN_FULL), false);
  assert.equal(isEngine(['crates/supercov-engine/src/lib.rs', 'README.md']), true);
  assert.equal(isEngine(['scripts/ci-tiers.mjs', 'docs/cli.md', 'runtime/node/runtime.mjs']), false);
});

test('a tier passes when no job failed or was cancelled, and says whether every test ran', () => {
  assert.deepEqual(verdict({ plan: { result: 'success' }, check: { result: 'success' }, wasm: { result: 'skipped' } }, true), { state: 'success', description: IN_FULL });
  assert.equal(verdict({ plan: { result: 'success' } }, false).description.startsWith(IN_FULL), false);
  assert.deepEqual(verdict({ plan: { result: 'success' }, check: { result: 'failure' }, lint: { result: 'cancelled' } }, true),
    { state: 'failure', description: 'check failed, lint was cancelled' });
  assert.equal(verdict({}, true).state, 'failure');
});

test('a release needs both tiers in full, from GitHub Actions, as their newest statuses say', () => {
  const by = (context, state, description, login = 'github-actions[bot]') => ({ context, state, description, creator: { login } });
  assert.deepEqual(missing([by('Fast tier', 'success', IN_FULL), by('Slow tier', 'success', IN_FULL)]), []);
  // Newest first: a later failure stands over an earlier pass.
  assert.deepEqual(missing([by('Slow tier', 'failure', 'x failed'), by('Fast tier', 'success', IN_FULL), by('Slow tier', 'success', IN_FULL)]), ['Slow tier is failure']);
  assert.deepEqual(missing([by('Fast tier', 'success', 'Passed on what the change can affect'), by('Slow tier', 'pending', 'Running')]),
    ['Fast tier passed on part of the tests only', 'Slow tier is pending']);
  // Anyone who can push can post a status: only GitHub Actions' count.
  assert.deepEqual(missing([by('Fast tier', 'success', IN_FULL, 'someone'), by('Slow tier', 'success', IN_FULL, 'someone')]), ['no Fast tier status', 'no Slow tier status']);
});

test('the newest run that set a tier on a commit stands, and an older one does not set it again', async () => {
  const { standingRun } = await import('../../scripts/ci-tiers.mjs');
  const by = (context, run, login = 'github-actions[bot]') => ({ context, creator: { login }, target_url: `https://github.com/o/r/actions/runs/${run}` });
  assert.equal(standingRun([by('Slow tier', 45833849393), by('Slow tier', 45833800101)], 'Slow tier'), 45833849393);
  assert.equal(standingRun([by('Fast tier', 7)], 'Slow tier'), 0);
  assert.equal(standingRun([by('Slow tier', 9, 'someone')], 'Slow tier'), 0);
  assert.equal(standingRun([], 'Slow tier'), 0);
});

test('a push to main runs the slow tier in full: what merged, with whatever merged beside it', () => {
  const pushed = decide('push', { ref: 'refs/heads/main' });
  assert.deepEqual([pushed.run, pushed.full, pushed.deferred, pushed.pending], [true, true, undefined, undefined]);
  assert.match(pushed.reason, /a push to main, in full/u);
});

test("a push to main with its pull request's tree reuses a tier that passed there in full", async () => {
  const { reusedFrom, reusedDescription } = await import('../../scripts/ci-tiers.mjs');
  const by = (context, state, description, login = 'github-actions[bot]') => ({ context, state, description, creator: { login } });
  const head = '44cc49b6f0e1d2c3b4a5968778695a4b3c2d1e0f';
  const passed = [by('Fast tier', 'success', IN_FULL), by('Slow tier', 'success', IN_FULL)];
  const same = { tree: 't1', head, headTree: 't1', statuses: passed };
  assert.equal(reusedFrom('Slow tier', same), head);
  assert.equal(reusedFrom('Fast tier', same), head);
  // Another tree (main moved before the merge, so the merge holds more) runs.
  assert.equal(reusedFrom('Slow tier', { ...same, headTree: 't2' }), '');
  assert.equal(reusedFrom('Slow tier', { ...same, tree: '' }), '');
  assert.equal(reusedFrom('Slow tier', { ...same, head: '' }), '');
  // Only a pass in full from GitHub Actions, the newest that tier has: not
  // the pull request's deferral to main, a pass on part of the tests, a failure after a pass,
  // or a status anyone else posted.
  for (const statuses of [
    [by('Slow tier', 'success', ON_MAIN)],
    [by('Fast tier', 'success', 'Passed on what the change can affect')],
    [by('Slow tier', 'failure', 'react failed'), by('Slow tier', 'success', IN_FULL)],
    [by('Slow tier', 'pending', 'Running: a push to a release pull request, in full')],
    [by('Slow tier', 'success', IN_FULL, 'someone')],
    [],
  ]) {
    assert.equal(reusedFrom('Slow tier', { ...same, statuses }) || reusedFrom('Fast tier', { ...same, statuses }), '', JSON.stringify(statuses));
  }
  // What it says counts as a pass in full for a release, and names the head.
  const description = reusedDescription(head);
  assert.equal(description.startsWith(IN_FULL), true);
  assert.match(description, /44cc49b6f0e1/u);
  assert.deepEqual(missing([by('Fast tier', 'success', description), by('Slow tier', 'success', description)]), []);
  assert.ok(description.length <= 140);
});

test('the slow tier of a reused push to main runs nothing and says whose pass stands', () => {
  const reused = decide('push', { ref: 'refs/heads/main' }, '44cc49b6f0e1d2c3');
  assert.deepEqual([reused.run, reused.reused], [false, '44cc49b6f0e1d2c3']);
  assert.match(reused.reason, /the tree of its pull request's head 44cc49b6f0e1, which passed in full/u);
  // Nothing reused: it runs in full. A pull request event never reuses.
  assert.deepEqual([decide('push', {}, '').run, decide('push', {}, '').full], [true, true]);
  assert.equal(decide('pull_request', { action: 'synchronize', pull_request: pull({ title: 'Release 4.30.3' }) }, 'abc').run, true);
});

test("the fast tier's verdict of a reused run names the head, unless a job failed", async () => {
  const { reusedDescription } = await import('../../scripts/ci-tiers.mjs');
  const skipped = { plan: { result: 'success' }, check: { result: 'skipped' }, lint: { result: 'skipped' } };
  assert.deepEqual(verdict(skipped, false, '44cc49b6f0e1'), { state: 'success', description: reusedDescription('44cc49b6f0e1') });
  assert.equal(verdict({ plan: { result: 'failure' } }, false, '44cc49b6f0e1').state, 'failure');
  assert.deepEqual(verdict(skipped, true, ''), { state: 'success', description: IN_FULL });
});

test('a release pull request over a commit that passed in full runs only its release gates, and says whose pass stands', () => {
  const release = pull({ title: 'Release 4.33.0', head: { ref: 'release/4.33.0', sha: 'abc' } });
  const base = '0123456789abcdef0123';
  const decided = decide('pull_request', { action: 'synchronize', pull_request: release }, '', base);
  assert.equal(decided.run, true);
  assert.equal(decided.released, base);
  // Without such a commit, in full as before; and never for another pull request.
  assert.equal(decide('pull_request', { action: 'synchronize', pull_request: release }).released, undefined);
  assert.equal(decide('pull_request', { action: 'synchronize', pull_request: pull() }, '', base).deferred, ON_MAIN);
  const passed = verdict({ decide: { result: 'success' }, 'self-coverage': { result: 'skipped' }, 'release-gates': { result: 'success' } }, true, '', base);
  assert.equal(passed.state, 'success');
  assert.ok(passed.description.startsWith(IN_FULL));
  assert.match(passed.description, /0123456789ab/u);
  assert.ok(passed.description.length <= 140);
  assert.equal(verdict({ 'release-gates': { result: 'failure' } }, true, '', base).state, 'failure');
});

test('release files are the version, the changelog, removed fragments and the new recordings', () => {
  const bump = (filename, from, to) => ({ filename, status: 'modified', patch: `@@ -1,3 +1,3 @@\n context\n-  "version": "${from}",\n+  "version": "${to}",\n context` });
  const release = [
    bump('package.json', '4.32.0', '4.33.0'),
    bump('Cargo.toml', '4.32.0', '4.33.0'),
    { filename: 'CHANGELOG.md', status: 'modified', patch: '@@ -1 +1,3 @@\n+## 4.33.0\n+\n+- A fix' },
    { filename: 'README.md', status: 'modified', patch: '@@ -1 +1 @@\n-Contributors: a\n+Contributors: a, b' },
    { filename: 'changelog.d/fixed/a-fix.md', status: 'removed', patch: '@@ -1 +0,0 @@\n-A fix' },
    { filename: 'tests/compat/runs/python-pytest/4.33.0/runs/full/summary.json', status: 'added', patch: '@@ -0,0 +1 @@\n+{}' },
  ];
  assert.equal(beyondRelease(release, '4.32.0', '4.33.0'), '');
  // Anything more is the first file that is more.
  const code = { filename: 'crates/supercov-engine/src/lib.rs', status: 'modified', patch: '@@ -1 +1 @@\n-let a = 1;\n+let a = 2;' };
  assert.equal(beyondRelease([...release, code], '4.32.0', '4.33.0'), code.filename);
  // A line beside the version, a dependency added, an old release's recording, a fragment added.
  const beside = { filename: 'package.json', status: 'modified', patch: '@@ -1 +1 @@\n-  "version": "4.32.0", "x": 1\n+  "version": "4.33.0", "x": 2' };
  assert.equal(beyondRelease([beside], '4.32.0', '4.33.0'), 'package.json');
  const dependency = { filename: 'Cargo.toml', status: 'modified', patch: '@@ -1 +1,2 @@\n-version = "4.32.0"\n+version = "4.33.0"\n+serde = "1"' };
  assert.equal(beyondRelease([dependency], '4.32.0', '4.33.0'), 'Cargo.toml');
  const old = { filename: 'tests/compat/runs/python-pytest/4.31.0/runs/full/summary.json', status: 'added', patch: '@@ -0,0 +1 @@\n+{}' };
  assert.equal(beyondRelease([old], '4.32.0', '4.33.0'), old.filename);
  const fragment = { filename: 'changelog.d/fixed/b.md', status: 'added', patch: '@@ -0,0 +1 @@\n+B' };
  assert.equal(beyondRelease([fragment], '4.32.0', '4.33.0'), fragment.filename);
  // A file without a patch (too large to show), and no bump at all.
  assert.equal(beyondRelease([{ filename: 'package-lock.json', status: 'modified' }], '4.32.0', '4.33.0'), 'package-lock.json');
  assert.equal(beyondRelease(release, '4.32.0', '4.32.0'), 'no version bump');
});

test('a request that did not reach GitHub is made again, and an answer of its is not', () => {
  // What failed the Slow tier's plan on 2026-12-23.
  const lost = 'Get "https://api.github.com/repos/a/b/commits/c/statuses": dial tcp 20.29.134.17:443: i/o timeout';
  assert.equal(transient(lost), true);
  assert.equal(transient('gh: Bad Gateway (HTTP 502)'), true);
  assert.equal(transient('gh: Not Found (HTTP 404)'), false);
  let calls = 0;
  const failing = (times, message) => () => {
    calls += 1;
    if (calls <= times) throw new Error(message);
    return calls;
  };
  assert.equal(again(failing(2, lost), [0, 0]), 3);
  calls = 0;
  assert.throws(() => again(failing(9, lost), [0, 0]), /i\/o timeout/u);
  assert.equal(calls, 3);
  calls = 0;
  assert.throws(() => again(failing(1, 'gh: Not Found (HTTP 404)'), [0, 0]), /404/u);
  assert.equal(calls, 1);
});

function mapReader({ artifacts, standalone = [], slow = [], jobs = [] }) {
  return (...args) => {
    if (args.includes('--workflow')) {
      const file = args[args.indexOf('--workflow') + 1];
      return JSON.stringify(file === 'self-coverage.yml' ? standalone : slow);
    }
    if (args.includes('--paginate')) return jobs.join('\n');
    return JSON.stringify({ artifacts });
  };
}

function measurement(id, head, workflow = {}) {
  const run = { databaseId: id, event: 'push', headSha: head, headBranch: 'main', attempt: 1, conclusion: 'success', ...workflow };
  const artifact = {
    name: 'affected-map', size_in_bytes: 123, expired: false,
    workflow_run: { id, head_sha: head, head_branch: 'main', head_repository_id: 1, repository_id: 1 },
  };
  return { run, artifact };
}

test('a scheduled measurement needs a live map of the same commit, in either workflow', () => {
  const older = measurement(1, 'past', { event: 'schedule' });
  const push = measurement(2, 'current');
  const skipped = measurement(3, 'next', { event: 'schedule' });
  const read = mapReader({
    artifacts: [older.artifact, push.artifact],
    standalone: [older.run, skipped.run],
    slow: [push.run],
  });
  const newest = { id: 2, head: 'current' };
  assert.deepEqual(coverageMaps('', read), [newest, { id: 1, head: 'past' }]);
  assert.deepEqual(coverageMaps('current', read), [newest]);
  assert.deepEqual(coverageMaps('next', read), []);
});

test('a push still testing compatibility can supply a map only after coverage passed', () => {
  const { run, artifact } = measurement(7, 'here', { conclusion: '' });
  const jobs = ['self-coverage / Merge ubuntu-latest', 'self-coverage / measured'];
  const find = (done) => coverageMaps('here', mapReader({ artifacts: [artifact], slow: [run], jobs: done }));
  assert.deepEqual(find(jobs), [{ id: 7, head: 'here' }]);
  for (const partial of [[], jobs.slice(1), jobs.slice(0, 1)]) assert.deepEqual(find(partial), []);
});

test('a missing, expired or untrusted artifact leaves the full measurement due', () => {
  const { run, artifact } = measurement(1, 'here');
  const find = (source, kept) => coverageMaps('here', mapReader({ artifacts: [kept], slow: [source] }));
  for (const change of [{ expired: true }, { name: 'test-seconds' }, { size_in_bytes: 0 }, { workflow_run: null }]) {
    assert.deepEqual(find(run, { ...artifact, ...change }), []);
  }
  for (const change of [{ id: 3 }, { head_sha: 'other' }, { head_branch: 'topic' }, { head_repository_id: 4 }]) {
    assert.deepEqual(find(run, { ...artifact, workflow_run: { ...artifact.workflow_run, ...change } }), []);
  }
  for (const change of [{ headBranch: 'topic' }, { event: 'pull_request' }, { conclusion: 'failure' }, { attempt: 2 }]) {
    assert.deepEqual(find({ ...run, ...change }, artifact), []);
  }
  assert.deepEqual(coverageMaps('here', () => { throw new Error('unavailable'); }), []);
});
