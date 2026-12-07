import { test } from 'node:test'
import assert from 'node:assert/strict'

// An error's stack: the same value each read, a string to typeof, there unless deleted, and
// truthy; its text is never read here.
test('a stack is itself, a string, and there', () => {
  const e = new Error('boom')
  assert.equal(e.stack, e.stack)
  assert.equal(typeof e.stack, 'string')
  assert.equal('stack' in e, true)
  assert.ok(e.stack)
  assert.equal(e.stack ?? 'none', e.stack)
  const held = { s: e.stack }
  assert.equal(held.s, e.stack)
})

test('an own stack replaces it', () => {
  const e = new TypeError('x')
  e.stack = 'custom'
  assert.equal(e.stack, 'custom')
})
