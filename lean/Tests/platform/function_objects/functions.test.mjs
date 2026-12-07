import { test } from 'node:test'
import assert from 'node:assert/strict'

// A bundler's re-export object (`__toESM` copies each member as a getter): a method read through
// an accessor is called with the object as `this`.
test('a method read through an accessor', () => {
  const from = {
    parse(text) { return { type: text.split(';')[0], self: this === to } },
    format: (x) => `[${x}]`,
  }
  const to = {}
  for (const k of Object.keys(from))
    Object.defineProperty(to, k, { get: () => from[k], enumerable: true })
  assert.deepEqual(to.parse('text/plain; charset=utf-8'), { type: 'text/plain', self: true })
  assert.equal(to.format(1), '[1]')
  let reads = 0
  const counted = {}
  Object.defineProperty(counted, 'format', { get: () => { reads++; return from.format } })
  assert.equal(counted.format(2) + counted.format(3), '[2][3]')
  assert.equal(reads, 2)
})

// An ES5 constructor (the content-type package's ContentType).
function ContentType(type) {
  this.parameters = Object.create(null)
  this.type = type
}

test('new on an ordinary function', () => {
  const c = new ContentType('text/plain')
  assert.equal(c.type, 'text/plain')
  assert.deepEqual(Object.keys(c), ['parameters', 'type'])
  assert.equal(Object.getPrototypeOf(c), ContentType.prototype)
  assert.equal(ContentType.prototype.constructor, ContentType)
  assert.deepEqual(Object.keys(ContentType.prototype), [])
  assert.equal(c.constructor, ContentType)
})

test('methods on the prototype, and a replaced prototype', () => {
  function Point(x, y) { this.x = x; this.y = y }
  Point.prototype.sum = function () { return this.x + this.y }
  assert.equal(new Point(1, 2).sum(), 3)
  const Expr = function (v) { this.v = v }
  Expr.prototype = { twice() { return this.v * 2 } }
  const e = new Expr(4)
  assert.equal(e.twice(), 8)
  assert.equal(Object.getPrototypeOf(e), Expr.prototype)
})

test('an object a constructor returns replaces this; a primitive does not', () => {
  function Boxed() { this.lost = true; return { kept: 1 } }
  function Prim() { this.kept = 2; return 7 }
  assert.deepEqual(new Boxed(), { kept: 1 })
  const p = new Prim()
  assert.deepEqual(Object.keys(p), ['kept'])
  assert.equal(Object.getPrototypeOf(p), Prim.prototype)
})

test('arrows, methods, async functions and generators are not constructors', () => {
  const arrow = () => 1
  const o = { m() { return 1 } }
  async function af() {}
  function* gf() {}
  assert.throws(() => new arrow(), TypeError)
  assert.throws(() => new o.m(), TypeError)
  assert.throws(() => new af(), TypeError)
  assert.throws(() => new gf(), TypeError)
})
