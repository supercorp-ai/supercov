import assert from 'node:assert/strict';
import test from 'node:test';
import { withIds } from './archive.mjs';

test('Rust events preserve sequence changes, phases and the surrounding id position', () => {
  const ids = ['first', 'second'].map((value) => Buffer.from(value));
  const events = Buffer.from([4, 4, 1, 4, 0, 2, 5, 3, 1, 0]);
  const record = Buffer.concat([Buffer.from([1, 2]), events, Buffer.from([1, 1])]);
  assert.equal(withIds(record, ids).toString(), 'second[2,0,1,0,1,0,1,-1,-2,1,1,1,1,1,1,0]first');
  for (let n = 1; n < events.length; ++n) {
    assert.throws(() => withIds(events.subarray(0, n), ids), /invalid packed number/);
  }
  assert.equal(withIds(Buffer.from([4, 0]), ids).toString(), '[]');
  assert.equal(withIds(Buffer.from([2, 2, 0, 2]), ids).toString(), '["first","second"]');
});

test('the archive reader preserves full-width event integers', () => {
  const bytes = Buffer.from([4, 1, 1, 130, 128, 128, 128, 128, 128, 128, 32, 0]);
  assert.equal(withIds(bytes, []).toString(), '[9007199254740993,0,1,0]');
  assert.throws(() => withIds(Buffer.from([4, 1, 1, ...Array(9).fill(128), 0, 0]), []), /invalid packed number/);
});
