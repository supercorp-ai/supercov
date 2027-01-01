import assert from 'node:assert/strict';
import { allPages } from './query-pages.mjs';

// A line cannot list the tests that hit nothing. Ask the test index for
// all IDs, including skipped tests. One match returns a detail page whose
// offset counts observations within that test, not additional tests.
export function testList(query, run, { tests, setups = 0, testOutcomes = {} }) {
  const count = tests + setups;
  function page(offset) {
    const reply = query(['test', '', '--limit', '0', '--offset', String(offset)]);
    if (!offset && count === 0 && reply.error?.code === 'TEST_NOT_FOUND') {
      return { data: { run, tests: [] } };
    }
    assert.equal(reply.data?.run, run, 'missing test list or wrong run');
    return reply;
  }
  const first = page(0);
  const rows = first.data.paginationAppliesTo
    ? first.data.tests
    : allPages('tests', offset => offset ? page(offset) : first).data.tests;
  if (first.data.paginationAppliesTo) assert.equal(rows.length, 1);
  // The index also includes background entries. Setup and background
  // outcomes are absent from the summary's per-outcome counts.
  assert.ok(rows.length >= count, `summary has ${count} tests and setups, index lists ${rows.length}`);
  const totals = new Map();
  for (const { outcome } of rows) totals.set(outcome, (totals.get(outcome) ?? 0) + 1);
  for (const [outcome, expected] of Object.entries(testOutcomes)) {
    assert.ok((totals.get(outcome) ?? 0) >= expected, `too few ${outcome} tests in the index`);
  }
  return rows.map(({ id, name, outcome, provenance }) => {
    assert.ok(id && outcome, 'test index entry without an ID or outcome');
    return { id, name, outcome, provenance };
  });
}
