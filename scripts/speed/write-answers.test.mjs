import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { answerOrder } from './answer-order.mjs';
import { answerChunks } from './write-answers.mjs';

test('large answers keep every byte of the single-string representation', () => {
  const events = Array.from({ length: 3000 }, (_, i) => ({ id: i, scope: { phase: 'test\n"🧪"', empty: [], absent: undefined } }));
  const answers = { empty: {}, evidence: { 'file"1': events, 'file\n2': [undefined, null, false, 0] }, absent: undefined };
  const chunks = [...answerChunks(answers)];
  assert.ok(chunks.length > 2);
  assert.equal(chunks.join(''), JSON.stringify(answers, null, 1) + '\n');
});

test('decision values, condition order, source positions and probe table indexes are significant', () => {
  for (const [field, entries] of [
    ['values', [true, null, false]],
    ['conditions', [{ source: 'z' }, { source: 'a' }]],
    ['witness', [{ outcome: true }, { outcome: false }]],
    ['points', ['z', 'a']],
    ['decisions', ['z', 'a']],
    ['server/attempts/a.jsonl', [{ type: 'values', scope: { phase: 'test' } }, { type: 'hit' }]],
    ['server/background/b.jsonl', [{ type: 'values' }, { type: 'hit' }]],
    ['start', [23, 12]],
    ['end', [23, 14]],
  ]) {
    assert.deepEqual(answerOrder(field, entries), entries);
    assert.notDeepEqual(answerOrder(field, entries.toReversed()), entries);
  }
  assert.deepEqual(answerOrder('hits', ['b', 'a', 'a']), ['a', 'a', 'b']);
  assert.deepEqual(answerOrder('results.jsonl', [{ test: 'z' }, { test: 'a' }]), [{ test: 'a' }, { test: 'z' }]);
});

test('canonical comparison distinguishes a swapped MC/DC vector after reordering tests', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'supercov-answers-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const files = ['left', 'right'].map(name => join(dir, name + '.json'));
  const check = () => spawnSync(process.execPath, [join(import.meta.dirname, 'canonical-answers.mjs'), ...files], { encoding: 'utf8' });
  const a = { test: 'a', vector: { outcome: true, values: [true, false] } };
  const b = { test: 'b', vector: { outcome: false, values: [false, null] } };
  writeFileSync(files[0], JSON.stringify({ results: [a, b] }));
  writeFileSync(files[1], JSON.stringify({ results: [b, a] }));
  assert.equal(check().status, 0);
  a.vector.values.reverse();
  writeFileSync(files[1], JSON.stringify({ results: [b, a] }));
  const changed = check();
  assert.equal(changed.status, 1);
  assert.match(changed.stdout, /DIFFER/);
});
