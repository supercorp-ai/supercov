// Object.defineProperties and Object.create with descriptors, as a gateway pins `url` and
// `redirected` on a Response it rebuilds.
import { test } from 'node:test'
import assert from 'node:assert'

class Held {
  constructor(status) {
    this.status = status
  }
  get url() {
    return ''
  }
}

test('defineProperties pins own values over a getter of the class', () => {
  const held = new Held(200)
  const r = Object.defineProperties(held, {
    url: { value: 'http://a.example/x' },
    redirected: { value: true },
  })
  assert.strictEqual(r, held)
  assert.strictEqual(held.url, 'http://a.example/x')
  assert.strictEqual(held.redirected, true)
  assert.deepStrictEqual(Object.keys(held), ['status'])
  assert.strictEqual(Object.getOwnPropertyDescriptor(held, 'url').writable, false)
})

test('defineProperties takes accessors and enumerable data', () => {
  let seen = 0
  const o = Object.defineProperties({}, {
    a: { value: 1, enumerable: true, writable: true },
    b: { get() { seen++; return 2 }, enumerable: true },
  })
  assert.deepStrictEqual(Object.keys(o), ['a', 'b'])
  assert.strictEqual(o.a + o.b, 3)
  assert.strictEqual(seen, 1)
})

test('a description that is not an object is a TypeError, and nothing is defined', () => {
  const o = {}
  assert.throws(() => Object.defineProperties(o, { a: { value: 1 }, b: 2 }), TypeError)
  assert.strictEqual(Object.hasOwn(o, 'a'), false)
  assert.throws(() => Object.defineProperties(1, {}), TypeError)
})

test('Object.create with descriptors', () => {
  const o = Object.create(null, { x: { value: 7, enumerable: true }, y: { value: 8 } })
  assert.deepStrictEqual(Object.keys(o), ['x'])
  assert.strictEqual(o.x + o.y, 15)
})
