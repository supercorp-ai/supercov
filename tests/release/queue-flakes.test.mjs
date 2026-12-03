// What the merge queue lost to failures that were not the change's own: the
// flaky coverage a Self Coverage run reports, and whether a dropped pull
// request goes back into the queue (scripts/queue-flakes.mjs).
import assert from 'node:assert/strict';
import test from 'node:test';
import { decideRequeue, describeGap, flakyGaps, nextestOutcomes, recentFailure, requeueMarker } from '../../scripts/queue-flakes.mjs';

// The gap that dropped #440 and #442 from the queue on 2026-12-03.
const raced = { metric: 'branches', file: 'crates/supercov-engine/src/rust_worker.rs', line: 1804, missing: 'false' };

test('a gap is flaky where no commit since main last held 100% changed its file', () => {
  const own = { metric: 'lines', file: 'crates/supercov-engine/src/lifecycle.rs', line: 12 };
  assert.deepEqual(flakyGaps([raced, own], ['crates/supercov-engine/src/lifecycle.rs', 'docs/cli.md']), [raced]);
  assert.deepEqual(flakyGaps([raced], []), [raced]);
  assert.equal(describeGap(raced), '`crates/supercov-engine/src/rust_worker.rs:1804` branch false');
  assert.equal(describeGap({ metric: 'mcdc', file: 'a.rs', line: 3, needs: '`x` false' }), '`a.rs:3` MC/DC `x` false');
});

test("a nextest log's tests: failed on every try, or passed on one", () => {
  const log = [
    '2026-12-03T08:08:08.5630536Z \u001b[35;1m  TRY 1 FAIL\u001b[0m [ 153.248s] (─────────) \u001b[35;1msupercov::cli\u001b[0m \u001b[34;1ma_large_playwright_plan_runs_in_a_small_heap\u001b[0m',
    '2026-12-03T08:09:57.0097205Z \u001b[31;1m  TRY 2 FAIL\u001b[0m [ 108.449s] ( 100/2520) \u001b[35;1msupercov::cli\u001b[0m \u001b[34;1ma_large_playwright_plan_runs_in_a_small_heap\u001b[0m',
    '  TRY 1 FAIL [   9.040s] (───────) supercov::rust_mutation an_interrupted_rust_pass_judges_nothing_it_cut_short_and_resumes',
    '  TRY 2 PASS [   8.112s] ( 61/375) supercov::rust_mutation an_interrupted_rust_pass_judges_nothing_it_cut_short_and_resumes',
    '        PASS [   0.105s] (1856/2520) supercov-engine run_merge::tests::copies_of_one_run_are_merged_once_with_each_ones_verdicts',
    '        SLOW [> 60.000s] (─────────) supercov::cli a_large_playwright_plan_runs_in_a_small_heap',
  ].join('\n');
  const { failed, passed } = nextestOutcomes(log);
  assert.deepEqual(failed, ['supercov::cli a_large_playwright_plan_runs_in_a_small_heap']);
  assert.ok(passed.includes('supercov::rust_mutation an_interrupted_rust_pass_judges_nothing_it_cut_short_and_resumes'));
  assert.ok(passed.includes('supercov-engine run_merge::tests::copies_of_one_run_are_merged_once_with_each_ones_verdicts'));
});

test('a pull request goes back into the queue only when every failure is not its own', () => {
  const heap = 'supercov::cli a_large_playwright_plan_runs_in_a_small_heap';
  const files = ['crates/supercov-engine/src/process_supervision.rs'];
  const gathering = [{ name: 'Fast tier' }, { name: 'Slow tier' }, { name: 'self-coverage / measured' }];
  // A download, flaky coverage, and a test that passed on the pull request's CI.
  const ok = decideRequeue({
    jobs: [
      ...gathering,
      { name: 'check (24, 1)', warnings: ['check (24, 1) failed on a download npm ci did not finish in four attempts'] },
      { name: 'self-coverage / Merge ubuntu-latest', flakyCoverage: { gaps: [raced], flaky: [raced] } },
      { name: 'check (25, 3)', tests: [heap] },
    ],
    files,
    passedElsewhere: new Set([heap]),
  });
  assert.equal(ok.requeue, true, JSON.stringify(ok));
  assert.equal(ok.reasons.length, 3);
  // A test that never passed elsewhere may be the change's.
  const unproven = decideRequeue({ jobs: [{ name: 'check (25, 3)', tests: [heap] }], files, passedElsewhere: new Set() });
  assert.deepEqual([unproven.requeue, unproven.blockers.length], [false, 1]);
  // A gap in a file the pull request changes, or one changed since main held 100%.
  const own = { ...raced, file: files[0] };
  for (const flakyCoverage of [{ gaps: [own], flaky: [own] }, { gaps: [raced], flaky: [] }]) {
    assert.equal(decideRequeue({ jobs: [{ name: 'self-coverage / Merge ubuntu-latest', flakyCoverage }], files, passedElsewhere: new Set() }).requeue, false);
  }
  // A failure it cannot read (clippy, a build), or nothing failed but the gatherers.
  assert.equal(decideRequeue({ jobs: [{ name: 'lint', warnings: [] }], files, passedElsewhere: new Set() }).requeue, false);
  assert.equal(decideRequeue({ jobs: gathering, files, passedElsewhere: new Set() }).requeue, false);
  // A test job that failed with no test named (a build error) is not read as flaky.
  assert.equal(decideRequeue({ jobs: [{ name: 'check (25, 1)', tests: [] }], files, passedElsewhere: new Set() }).requeue, false);
  assert.equal(requeueMarker('abc'), '<!-- supercov:requeued abc -->');
});

test('a drop is a failure\'s only when the group failed just now', () => {
  const now = Date.parse('2026-12-03T12:00:00Z');
  assert.equal(recentFailure(now - 2 * 60_000, now), true);
  assert.equal(recentFailure(now - 40 * 60_000, now), false);
  assert.equal(recentFailure(0, now), false);
});
