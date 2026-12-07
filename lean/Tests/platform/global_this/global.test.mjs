import { test } from 'node:test'
import assert from 'node:assert/strict'

test('Node has no window or document on globalThis', () => {
  const g = globalThis
  assert.equal(g.window !== void 0 && g.document !== void 0 ? 'browser' : 'node', 'node')
  assert.equal(typeof globalThis.window, 'undefined')
  assert.equal(globalThis.document, undefined)
  assert.equal('window' in globalThis, false)
})

test('globalThis reads the globals a program sees', () => {
  const g = globalThis
  assert.equal(g.process, process)
  assert.equal(typeof g.setTimeout, 'function')
  assert.equal(g.JSON.stringify({ a: 1 }), '{"a":1}')
})

test('Math.random gives numbers in [0, 1)', () => {
  const xs = Array.from({ length: 20 }, () => Math.random())
  assert.ok(xs.every((x) => typeof x === 'number' && x >= 0 && x < 1))
  assert.ok(new Set(xs).size > 1)
})
