// Top-level await in a test file: tests registered before and after it all run, after the
// file's code has finished, and the awaited values are there when they do.
import { test } from 'node:test'
import assert from 'node:assert/strict'

const order = []
test('registered before the await', () => {
  order.push('first test')
  assert.deepEqual(order, ["before", "first test"])
})
order.push('before')
await new Promise((resolve) => setTimeout(resolve, 5))
order.push('after timer')
const value = await Promise.resolve(42)
order.push('after promise')
for (const n of [1, 2]) test(`registered after the await ${n}`, () => assert.equal(value, 42))
