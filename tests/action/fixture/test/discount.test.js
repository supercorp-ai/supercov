import assert from 'node:assert/strict';
import test from 'node:test';
import { discounted } from '../src/price.js';

test('no code', () => {
  assert.equal(discounted(10, ''), 10);
});
