// The event loop, timers, EventEmitter and the test runner, against Node.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { EventEmitter, once } from 'node:events'
import { setTimeout as delay } from 'node:timers/promises'

test('timers fire in due order, after microtasks', async () => {
  const log = []
  setTimeout(() => log.push('t20'), 20)
  setTimeout(() => log.push('t10'), 10)
  setImmediate(() => log.push('immediate'))
  Promise.resolve().then(() => log.push('micro'))
  queueMicrotask(() => log.push('queued'))
  process.nextTick(() => log.push('tick'))
  await delay(50)
  assert.deepEqual(log.filter((x) => x !== 'tick'), ['micro', 'queued', 'immediate', 't10', 't20'])
})

test('a five-second wait is virtual', async () => {
  const start = Date.now()
  await delay(5000)
  assert.ok(Date.now() - start >= 5000)
})

test('intervals repeat until cleared', async () => {
  let n = 0
  const timer = setInterval(() => {
    n++
    if (n === 3) clearInterval(timer)
  }, 10)
  await delay(100)
  assert.equal(n, 3)
})

test('EventEmitter calls listeners in order; once removes itself', () => {
  const e = new EventEmitter()
  const seen = []
  e.on('x', (a) => seen.push('on ' + a))
  e.once('x', (a) => seen.push('once ' + a))
  e.emit('x', 1)
  e.emit('x', 2)
  assert.deepEqual(seen, ['on 1', 'once 1', 'on 2'])
  assert.equal(e.listenerCount('x'), 1)
  assert.throws(() => e.emit('error', new Error('boom')), /boom/)
})

test('once() resolves with the event arguments', async () => {
  const e = new EventEmitter()
  setTimeout(() => e.emit('ready', 'a', 'b'), 5)
  const args = await once(e, 'ready')
  assert.deepEqual(args, ['a', 'b'])
})

class Counter extends EventEmitter {
  constructor() {
    super()
    this.count = 0
  }
  bump() {
    this.count++
    this.emit('bump', this.count)
  }
}

test('a translated class extends EventEmitter', async (t) => {
  const c = new Counter()
  const got = []
  c.on('bump', (n) => got.push(n))
  c.bump()
  c.bump()
  assert.deepEqual(got, [1, 2])
  await t.test('a subtest', () => {
    assert.equal(c.count, 2)
  })
})

test('a failing assertion fails the test', () => {
  assert.equal(1 + 1, 3)
})

test('an unref timer does not keep a test alive', async () => {
  let fired = false
  setTimeout(() => {
    fired = true
  }, 1000).unref()
  await delay(10)
  assert.equal(fired, false)
})

test('t.after runs after the test', async (t) => {
  const log = []
  t.after(() => log.push('after'))
  log.push('body')
  assert.deepEqual(log, ['body'])
})
