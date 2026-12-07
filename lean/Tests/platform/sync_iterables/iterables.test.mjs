import { test } from 'node:test'
import assert from 'node:assert/strict'

// An object whose [Symbol.iterator] returns a built-in iterator: for-of, spread, destructuring
// and Array.from read it.
class Bag {
  constructor() { this.m = new Map([['b', 2], ['a', 1]]) }
  entries() { return [...this.m.entries()].sort() }
  [Symbol.iterator]() { return this.entries().values() }
}

test('a class with [Symbol.iterator]', () => {
  const b = new Bag()
  const seen = []
  for (const [k, v] of b) seen.push(k + v)
  assert.deepEqual(seen, ['a1', 'b2'])
  assert.deepEqual([...b], [['a', 1], ['b', 2]])
  const [first] = b
  assert.deepEqual(first, ['a', 1])
  assert.equal(typeof b[Symbol.iterator], 'function')
})

test('an object literal with [Symbol.iterator], and one without', () => {
  const viaMap = { m: new Map([['x', 1]]), [Symbol.iterator]() { return this.m.entries() } }
  assert.deepEqual(Array.from(viaMap), [['x', 1]])
  assert.throws(() => { for (const x of {}) assert.fail(x) }, TypeError)
})

test('Headers iterate as sorted [name, value] pairs', () => {
  const h = new Headers({ 'X-B': '2', 'content-type': 'application/json' })
  const out = {}
  for (const [name, value] of h) out[name] = value
  assert.deepEqual(Object.entries(out), [['content-type', 'application/json'], ['x-b', '2']])
  assert.deepEqual([...new Response('{}', { headers: { a: '1' } }).headers], [['a', '1'], ['content-type', 'text/plain;charset=UTF-8']])
})
