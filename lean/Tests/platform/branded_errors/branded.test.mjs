// The MCP SDK's branded error classes: a `static {}` block defines a read-only, non-enumerable
// `mcpBrand`; `static [Symbol.hasInstance]` makes `instanceof` accept any error carrying the brand.
import { test } from 'node:test'
import assert from 'node:assert'

const BRANDS = Symbol.for('test.errorBrands')
function stampErrorBrands(instance, ctor) {
  const brands = new Set()
  let current = ctor
  while (typeof current === 'function') {
    const brand = current.mcpBrand
    if (Object.prototype.hasOwnProperty.call(current, 'mcpBrand') && typeof brand === 'string') brands.add(brand)
    current = Object.getPrototypeOf(current)
  }
  if (brands.size === 0) return
  Object.defineProperty(instance, BRANDS, { value: brands, enumerable: false, configurable: true })
}
function brandedHasInstance(cls, value) {
  try {
    if (typeof value === 'object' && value !== null && Object.prototype.hasOwnProperty.call(cls, 'mcpBrand') &&
        typeof cls.mcpBrand === 'string' && Object.prototype.hasOwnProperty.call(value, BRANDS)) {
      const carried = value[BRANDS]
      if (carried && typeof carried.has === 'function' && carried.has(cls.mcpBrand)) return true
    }
  } catch {}
  return Function.prototype[Symbol.hasInstance].call(cls, value)
}
var ProtocolError = class ProtocolError extends Error {
  static {
    Object.defineProperty(this, 'mcpBrand', { value: 'mcp.ProtocolError' })
  }
  static [Symbol.hasInstance](value) {
    return brandedHasInstance(this, value)
  }
  constructor(code, message, data) {
    super(`MCP error ${code}: ${message}`)
    this.code = code
    this.data = data
    this.name = 'ProtocolError'
    stampErrorBrands(this, new.target)
  }
}
var NotFound = class extends ProtocolError {
  static {
    Object.defineProperty(this, 'mcpBrand', { value: 'mcp.NotFound' })
  }
  constructor(uri) { super(-32002, `not found: ${uri}`, { uri }) }
  get uri() { return this.data.uri }
}

test('static blocks run in order with static fields, this is the class', () => {
  const seen = []
  class A {
    static x = (seen.push('x'), 1)
    static { seen.push('block ' + this.x); this.y = this.x + 1 }
    static z = (seen.push('z'), this.y * 10)
    static { let local = 5; seen.push('second ' + local) }
  }
  assert.deepStrictEqual(seen, ['x', 'block 1', 'z', 'second 5'])
  assert.strictEqual(A.z, 20)
})

test('a read-only property is not written and not enumerated', () => {
  const o = { a: 1 }
  Object.defineProperty(o, 'fixed', { value: 'f' })
  assert.strictEqual(o.fixed, 'f')
  assert.deepStrictEqual(Object.keys(o), ['a'])
  assert.throws(() => { o.fixed = 'g' }, TypeError)
  assert.strictEqual(o.fixed, 'f')
  assert.strictEqual(Object.prototype.hasOwnProperty.call(o, 'fixed'), true)
  assert.deepStrictEqual({ ...o }, { a: 1 })
  Object.defineProperty(o, 'w', { value: 1, writable: true, enumerable: false, configurable: true })
  o.w = 2
  assert.strictEqual(o.w, 2)
  assert.deepStrictEqual(Object.keys(o), ['a'])
})

test('the brand is the class own, read-only', () => {
  assert.strictEqual(ProtocolError.mcpBrand, 'mcp.ProtocolError')
  assert.strictEqual(NotFound.mcpBrand, 'mcp.NotFound')
  assert.throws(() => { NotFound.mcpBrand = 'x' }, TypeError)
})

test('instanceof through Symbol.hasInstance', () => {
  const e = new NotFound('file:///x')
  assert.strictEqual(e instanceof NotFound, true)
  assert.strictEqual(e instanceof ProtocolError, true)
  assert.strictEqual(e instanceof Error, true)
  assert.strictEqual(e.uri, 'file:///x')
  assert.strictEqual(e.message, 'MCP error -32002: not found: file:///x')
  assert.strictEqual(new Error('plain') instanceof ProtocolError, false)
  assert.strictEqual({} instanceof NotFound, false)
  // a foreign error carrying the brand passes
  const foreign = new Error('foreign')
  Object.defineProperty(foreign, BRANDS, { value: new Set(['mcp.NotFound']), enumerable: false, configurable: true })
  assert.strictEqual(foreign instanceof NotFound, true)
  assert.strictEqual(foreign instanceof ProtocolError, false)
})
