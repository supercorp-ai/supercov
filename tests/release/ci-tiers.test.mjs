// The two tiers: when the slow tier runs, the status each tier posts, and
// what a release requires of the statuses of its tree.
import assert from 'node:assert/strict';
import test from 'node:test';
import { decide, IN_FULL, ON_MAIN, missing, verdict } from '../../scripts/ci-tiers.mjs';

const pull = (fields = {}) => ({ title: 'Measure the thing', head: { ref: 'feature/x', sha: 'abc' }, labels: [], draft: false, ...fields });

test('a pull request leaves the slow tier to main, after the merge, and says so as a passing status', () => {
  for (const action of ['opened', 'synchronize', 'reopened', 'ready_for_review']) {
    const decided = decide('pull_request', { action, pull_request: pull({ labels: [{ name: 'ready' }] }) });
    assert.deepEqual([decided.run, decided.deferred, decided.pending], [false, ON_MAIN, undefined]);
  }
  // A draft cannot be queued, and says the same.
  assert.equal(decide('pull_request', { action: 'synchronize', pull_request: pull({ draft: true }) }).deferred, ON_MAIN);
  // It is not "in full": a release reads the statuses of the commit the queue merged.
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
