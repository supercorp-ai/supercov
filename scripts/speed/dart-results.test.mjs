import assert from 'node:assert/strict';
import test from 'node:test';
import { dartResults, dartSaved } from './dart-results.mjs';

const suite = (id, path) => ({ type: 'suite', suite: { id, path } });
const begin = (id, suiteID, name) => ({ type: 'testStart', test: { id, suiteID, name } });
const end = (testID, fields) => ({ type: 'testDone', testID, result: 'success', skipped: false, ...fields });
const done = { type: 'done', success: true };
const lines = (...events) => events.map(event => JSON.stringify(event)).join('\n');

test('Dart matches repeated titles per file while reserving literal suffixes', () => {
  const events = lines(
    suite(1, 'a.dart'), suite(2, 'b.dart'),
    begin(0, 1, 'loading a.dart'), end(0, { hidden: true }),
    begin(1, 1, 'same'), begin(2, 2, 'same'), end(2), end(1, { skipped: true }),
    begin(3, 1, 'same'), end(3, { result: 'failure', retried: true }),
    begin(4, 1, 'same'), end(4),
    begin(5, 1, 'same [2]'), end(5),
    begin(6, 1, 'line\ntwo'), end(6), done,
  );
  assert.deepEqual(dartResults(events).map(line => JSON.parse(line)), [
    ['a.dart', 'line\ntwo', 'passed'],
    ['a.dart', 'same [1]', 'skipped'],
    ['a.dart', 'same [2]', 'passed'],
    ['a.dart', 'same [3]', 'passed'],
    ['b.dart', 'same', 'passed'],
  ]);
});

test('Dart checks for missing events, broken associations and failures', () => {
  const start = [suite(1, 'f.dart'), begin(1, 1, 'first')];
  for (const events of [
    [...start], [...start, done], [...start, end(1)], [...start, end(2), done],
    [...start, end(1), done, end(1)], [...start, end(1), { ...done, success: false }],
    [...start, end(1, { result: 'error' }), done], [...start, end(1, { hidden: true }), done],
    [begin(1, 1, 'first'), end(1), done], [...start, ...start, end(1), done],
  ]) assert.throws(() => dartResults(lines(...events)));
});

test('Dart checks the archived outcome against the test, file and run', () => {
  const item = (fields = {}) => ({
    path: 'results/00000000/mcdc.json',
    bytes: Buffer.from(JSON.stringify({
      role: 'test', test: 'check::🕵', testId: 'worker::check::🕵', testFile: 'worker',
      retry: 0, status: 'passed',
      scope: {
        workerId: 'worker', runId: 'r', testId: 'worker::check::🕵', retry: 0,
        testKey: 'owned-test:9ba318ec47c4dd3537c8175f',
        attemptId: 'owned-attempt:4f320c320a58f6a6aee87c79',
      },
      ...fields,
    })),
  });
  const expected = dartResults(lines(suite(1, 'worker'), begin(2, 1, 'check::🕵'), end(2), done));
  assert.deepEqual(dartSaved([item()], 'r'), expected);
  assert.notDeepEqual(dartSaved([item({ status: 'skipped' })], 'r'), expected);
  assert.throws(() => dartSaved([item({ testFile: 'other' })], 'r'));
  assert.throws(() => dartSaved([item()], 'wrong'), /wrong run/);
  assert.throws(() => dartSaved([item({ role: 'setup' })], 'r'), /no Dart tests/);
  assert.throws(() => dartSaved([item(), item()], 'r'), /duplicate Dart record/);
});
