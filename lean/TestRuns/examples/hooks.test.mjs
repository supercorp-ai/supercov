// Suites and per-test hooks, top-level await of a dynamic import, and Error called without new.
import { test, describe, beforeEach, afterEach } from 'node:test'
import assert from 'node:assert/strict'
const { EventEmitter } = await import('node:events')
const order = []
beforeEach(() => order.push('outer before'))
afterEach(() => order.push('outer after'))
test('top level', () => {
  order.push('top')
  assert.equal(typeof EventEmitter, 'function')
})
describe('suite', () => {
  beforeEach(() => order.push('inner before'))
  afterEach(() => order.push('inner after'))
  test('inside', () => order.push('inside'))
  test('sees the order', () => {
    assert.deepEqual(order, ['outer before', 'top', 'outer after', 'outer before', 'inner before', 'inside', 'inner after', 'outer after', 'outer before', 'inner before'])
  })
})
test('errors without new', () => {
  const e = Error('outer', { cause: TypeError('inner') })
  assert.ok(e instanceof Error)
  assert.equal(e.cause.message, 'inner')
  assert.equal(Object.hasOwn({ a: 1 }, 'a'), true)
})
