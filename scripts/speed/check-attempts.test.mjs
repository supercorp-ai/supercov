import assert from 'node:assert/strict';
import test from 'node:test';
import { checkAttempts } from './check-attempts.mjs';
import { readAnswers } from './canonical.mjs';

const path = 'results/00000000/mcdc.json';
const record = {
  test: 'check::🕵', testId: 'worker::check::🕵', retry: 0,
  scope: {
    workerId: 'worker', runId: 'r', testId: 'worker::check::🕵', retry: 0,
    testKey: 'owned-test:9ba318ec47c4dd3537c8175f',
    attemptId: 'owned-attempt:4f320c320a58f6a6aee87c79',
  },
};
const evidence = change => ({ [path]: [{ ...record, scope: { ...record.scope, ...change } }] });

test('an incorrect attempt is detected before its run-specific ID is normalized', () => {
  const wrong = evidence({ attemptId: 'owned-attempt:000000000000000000000000' });
  const canonical = value => readAnswers(Buffer.from(JSON.stringify({ evidence: value })));
  assert.deepEqual(canonical(wrong), canonical(evidence()));
  checkAttempts(evidence(), 'r');
  assert.throws(() => checkAttempts(wrong, 'r'), /wrong attempt/);
  for (const [field, value] of Object.entries({
    runId: 'other', workerId: 'x', testKey: 'other', testId: 'other', retry: 1, attemptId: undefined,
  })) {
    assert.throws(() => checkAttempts(evidence({ [field]: value }), 'r'), /wrong|missing/, field);
  }
  assert.throws(() => checkAttempts({ [path]: [{ ...record, test: 'other' }] }, 'r'), /wrong package/);
  assert.throws(() => checkAttempts({ ...evidence(), 'results/00000001/mcdc.json': [record] }, 'r'), /repeated/);
});

test('Python and Ruby identify retries by test ID even when their display names differ', () => {
  for (const language of ['python', 'ruby']) {
    const testId = 'x.test[1]';
    const scope = {
      workerId: 'worker', runId: 'r', testId, retry: 1,
      testKey: `${language}-test:34754aa46eb2f750afea29e0`,
      attemptId: `${language}-attempt:8afa42883efc9c87e9642bd8`,
    };
    const retry = { scope, testId, retry: 1, test: 'display name' };
    checkAttempts({ [path]: [retry] }, 'r');
    assert.throws(() => checkAttempts({ [path]: [{ ...retry, retry: 2, scope: { ...scope, retry: 2 } }] }, 'r'), /wrong attempt/);
  }
});

test('background attempts belong to the run, and unrelated evidence stays unchanged', () => {
  const background = evidence({
    workerId: 'background', testId: 'go::background',
    testKey: 'owned-background:96229c0a1dcb79d7d50913f8',
    attemptId: 'owned-background-attempt:96229c0a1dcb79d7d50913f8',
  });
  Object.assign(background[path][0], { testId: 'go::background', role: 'background' });
  const other = evidence({ testKey: 'other', attemptId: 'other' });
  checkAttempts({ ...background, 'results/00000001/mcdc.json': other[path], 'notes.json': [{}] }, 'r');
  background[path][0].scope.attemptId = 'other';
  assert.throws(() => checkAttempts(background, 'r'), /wrong background attempt/);
});
