import assert from 'node:assert/strict';
import test from 'node:test';
import { testList } from './test-list.mjs';

const tests = ['passed', 'skipped', 'failed'].map((outcome, i) => ({
  id: `test-${i}`, name: 'same name', outcome, provenance: { runner: 'node:test' },
}));
function page(offset) {
  return {
    data: { run: 'r', tests: tests.slice(offset, offset + 2) },
    pagination: {
      offset, returned: offset ? 1 : 2, total: 3,
      hasMore: !offset, nextOffset: offset ? null : 2,
    },
  };
}

test('the test index keeps every outcome without reading any lines', () => {
  const calls = [];
  const query = args => { calls.push(args); return page(Number(args.at(-1))); };
  assert.deepEqual(testList(query, 'r', { tests: 3 }), tests);
  assert.deepEqual(calls, [
    ['test', '', '--limit', '0', '--offset', '0'],
    ['test', '', '--limit', '0', '--offset', '2'],
  ]);
  assert.throws(() => testList(query, 'r', { tests: 4 }), /index lists 3/);
  assert.throws(() => testList(query, 'wrong', { tests: 3 }), /wrong run/);
});

test('one match paginates hits within the test', () => {
  let calls = 0;
  const query = () => {
    assert.equal(++calls, 1);
    return {
      data: { run: 'r', paginationAppliesTo: 'hits', tests: [{ ...tests[0], hits: [1, 2] }] },
      pagination: { offset: 0, returned: 2, total: 8, hasMore: true, nextOffset: 2 },
    };
  };
  assert.deepEqual(testList(query, 'r', { tests: 1 }), [tests[0]]);
});

test('a later page cannot repeat a test or lose its outcome', () => {
  for (const change of [{ id: tests[0].id }, { outcome: undefined }]) {
    const query = args => {
      const offset = Number(args.at(-1));
      const reply = page(offset);
      if (offset) reply.data.tests = [{ ...tests[2], ...change }];
      return reply;
    };
    assert.throws(() => testList(query, 'r', { tests: 3 }));
  }
});

test('an empty index is allowed only for a run with no tests or setups', () => {
  const empty = () => ({ error: { code: 'TEST_NOT_FOUND' } });
  assert.deepEqual(testList(empty, 'r', { tests: 0 }), []);
  assert.throws(() => testList(empty, 'r', { tests: 0, setups: 1 }), /missing test list/);
  assert.throws(() => testList(empty, 'r', { tests: 1 }), /missing test list/);
  assert.throws(() => testList(() => ({ error: { code: 'NO_RUNS' } }), 'r', { tests: 0 }));
});

test('the index must include at least the reported setups and test outcomes', () => {
  const query = args => page(Number(args.at(-1)));
  const summary = { tests: 2, setups: 1, testOutcomes: { passed: 1, skipped: 1 } };
  assert.deepEqual(testList(query, 'r', summary), tests);
  assert.throws(() => testList(query, 'r', { ...summary, setups: 2 }), /index lists 3/);
  assert.throws(() => testList(query, 'r', { ...summary, testOutcomes: { skipped: 2 } }), /too few skipped/);
});
