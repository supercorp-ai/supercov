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

test('a mocked globalThis.fetch is the fetch code calls, until restored', async (t) => {
  const original = globalThis.fetch
  const calls = []
  t.mock.method(globalThis, 'fetch', async (url) => {
    calls.push(String(url))
    return new Response('mocked')
  })
  const res = await fetch('http://example.test/a')
  assert.equal(await res.text(), 'mocked')
  assert.deepEqual(calls, ['http://example.test/a'])
  t.mock.restoreAll()
  assert.equal(globalThis.fetch, original)
})

test('a global set on globalThis is read by name', () => {
  globalThis.answerForTest = 42
  assert.equal(answerForTest, 42)
  global.answerForTest = 43
  assert.equal(globalThis.answerForTest, 43)
})

test('a URL reads as its href', () => {
  const u = new URL('/a?b=1', 'http://example.test')
  assert.equal(String(u), 'http://example.test/a?b=1')
  assert.equal(`${u}#x`, 'http://example.test/a?b=1#x')
})
