import assert from 'node:assert/strict';
import test from 'node:test';
import { answerChunks } from './write-answers.mjs';

test('large answers keep every byte of the single-string representation', () => {
  const events = Array.from({ length: 3000 }, (_, i) => ({ id: i, scope: { phase: 'test\n"🧪"', empty: [], absent: undefined } }));
  const answers = { empty: {}, evidence: { 'file"1': events, 'file\n2': [undefined, null, false, 0] }, absent: undefined };
  const chunks = [...answerChunks(answers)];
  assert.ok(chunks.length > 2);
  assert.equal(chunks.join(''), JSON.stringify(answers, null, 1) + '\n');
});
