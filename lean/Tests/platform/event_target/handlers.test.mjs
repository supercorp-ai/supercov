import { test } from 'node:test'
import assert from 'node:assert/strict'

// A plain EventTarget never calls an on<type> property: a subclass that keeps its own onmessage
// (as the eventsource package does) calls it once, then dispatches to its listeners.
class Source extends EventTarget {
  constructor() {
    super()
    this.onmessage = null
  }
  emit(data) {
    const event = new MessageEvent('message', { data })
    if (this.onmessage) this.onmessage(event)
    this.dispatchEvent(event)
  }
}

test('an on<type> property of a plain EventTarget is not a handler', () => {
  const seen = []
  const s = new Source()
  s.onmessage = (e) => seen.push(['on', e.data])
  s.addEventListener('message', (e) => seen.push(['listener', e.data]))
  s.emit('a')
  s.emit('b')
  assert.deepEqual(seen, [['on', 'a'], ['listener', 'a'], ['on', 'b'], ['listener', 'b']])
})

test('a dispatched event reaches listeners only', () => {
  const seen = []
  const t = new EventTarget()
  t.onping = () => seen.push('on')
  t.addEventListener('ping', () => seen.push('listener'))
  t.dispatchEvent(new Event('ping'))
  assert.deepEqual(seen, ['listener'])
})

test("an AbortSignal's onabort is a handler", () => {
  const seen = []
  const c = new AbortController()
  c.signal.onabort = () => seen.push('onabort')
  c.signal.addEventListener('abort', () => seen.push('listener'))
  c.abort()
  assert.deepEqual(seen, ['onabort', 'listener'])
})
