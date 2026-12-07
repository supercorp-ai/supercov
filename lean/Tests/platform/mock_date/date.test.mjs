import { test } from 'node:test'
import assert from 'node:assert/strict'

const waitUntil = async (deadline) => {
  const seen = []
  while (Date.now() < deadline) {
    seen.push(Date.now())
    await new Promise((resolve) => setTimeout(resolve, 25))
  }
  return seen
}

test('a mocked Date.now is what code calling Date.now reads', (t) => {
  t.mock.method(Date, 'now', () => 42)
  assert.equal(Date.now(), 42)
})

test('Date.now is restored after a test that mocked it', () => {
  assert.notEqual(Date.now(), 42)
})

test('a loop on a mocked clock ends when fake timers move it', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  let now = 100
  t.mock.method(Date, 'now', () => now)
  const done = waitUntil(200)
  now += 50
  t.mock.timers.tick(25)
  await Promise.resolve()
  now += 50
  t.mock.timers.tick(25)
  assert.deepEqual(await done, [100, 150])
})

test('the fake timers Date api moves Date.now with tick', (t) => {
  t.mock.timers.enable({ apis: ['Date'] })
  assert.equal(Date.now(), 0)
  t.mock.timers.tick(30)
  assert.equal(Date.now(), 30)
})

test('a method mock restores itself; once implementations', (t) => {
  const o = { f: () => 'real' }
  const m = t.mock.method(o, 'f', () => 'fake')
  m.mock.mockImplementationOnce(() => 'once')
  assert.equal(o.f(), 'once')
  assert.equal(o.f(), 'fake')
  assert.equal(m.mock.callCount(), 2)
  m.mock.restore()
  assert.equal(o.f(), 'real')
  const g = t.mock.fn(() => 1, () => 2)
  assert.equal(g(), 2)
  g.mock.restore()
  assert.equal(g(), 1)
})
