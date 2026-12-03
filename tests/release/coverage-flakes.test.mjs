// Coverage a race decides: the gaps a Self Coverage run leaves in files no
// commit has changed since main last held 100% (scripts/coverage-flakes.mjs).
import assert from 'node:assert/strict';
import test from 'node:test';
import { describeGap, flakyGaps } from '../../scripts/coverage-flakes.mjs';

// The gap that dropped #440 and #442 from the merge queue on 2026-12-03.
const raced = { metric: 'branches', file: 'crates/supercov-engine/src/rust_worker.rs', line: 1804, missing: 'false' };

test('a gap is flaky where no commit since main last held 100% changed its file', () => {
  const own = { metric: 'lines', file: 'crates/supercov-engine/src/lifecycle.rs', line: 12 };
  assert.deepEqual(flakyGaps([raced, own], ['crates/supercov-engine/src/lifecycle.rs', 'docs/cli.md']), [raced]);
  assert.deepEqual(flakyGaps([raced], []), [raced]);
  assert.equal(describeGap(raced), '`crates/supercov-engine/src/rust_worker.rs:1804` branch false');
  assert.equal(describeGap({ metric: 'mcdc', file: 'a.rs', line: 3, needs: '`x` false' }), '`a.rs:3` MC/DC `x` false');
});
