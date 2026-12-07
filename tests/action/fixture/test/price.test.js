import assert from 'node:assert/strict';
import test from 'node:test';
import { total } from '../src/price.js';

test('total', () => {
  assert.equal(total(2, 3), 6);
});
