// `node:assert/strict` for translated test files, written in the JavaScript the translator
// takes. Where it cannot compare as Node does (Map, Set, errors, host objects, class
// instances' prototypes are not compared), it throws an error whose message starts with
// "shim-unsupported", so such a test is reported as not converted, never as proved.

export class AssertionError extends Error {}

function unsupported(what: string): never {
  throw new Error('shim-unsupported: ' + what)
}

function fail(message: any): never {
  if (message !== undefined && typeof message === 'object') throw message
  throw new AssertionError(message === undefined ? 'assertion failed' : message)
}

// SameValue (Object.is)
function same(a: any, b: any): boolean {
  if (a === b) return a !== 0 || 1 / a === 1 / b
  return a !== a && b !== b
}

function kindOf(v: any): string {
  if (v === null) return 'null'
  const t = typeof v
  if (t !== 'object') return t
  if (Array.isArray(v)) return 'array'
  if (v instanceof Map) return 'map'
  if (v instanceof Set) return 'set'
  if (v instanceof Error) return 'error'
  return 'object'
}

function deep(a: any, b: any): boolean {
  if (same(a, b)) return true
  const ka = kindOf(a)
  const kb = kindOf(b)
  if (ka !== kb) return false
  if (ka === 'map' || ka === 'set' || ka === 'error') unsupported('deepEqual of a ' + ka)
  if (ka !== 'array' && ka !== 'object') return false
  const keysA = Object.keys(a)
  const keysB = Object.keys(b)
  if (keysA.length !== keysB.length) return false
  for (const k of keysA) {
    if (!keysB.includes(k)) return false
    if (!deep(a[k], b[k])) return false
  }
  return true
}

// a regular expression (`instanceof RegExp` is not modelled)
function isRegExp(v: any): boolean {
  return typeof v === 'object' && v !== null && typeof v.source === 'string' && typeof v.test === 'function'
}

function matchesExpected(err: any, expected: any): boolean {
  if (expected === undefined) return true
  if (isRegExp(expected)) return expected.test(String(err))
  if (typeof expected === 'function') {
    if (expected === Error || expected === TypeError || expected === RangeError || expected === SyntaxError)
      return err instanceof expected
    if (expected.prototype !== undefined) unsupported('throws with a class')
    return expected(err) === true
  }
  if (typeof expected === 'object' && expected !== null) {
    if (typeof err !== 'object' || err === null) return false
    for (const k of Object.keys(expected)) {
      const want = expected[k]
      const got = err[k]
      if (isRegExp(want) && typeof got === 'string') {
        if (!want.test(got)) return false
      } else if (!deep(got, want)) return false
    }
    return true
  }
  unsupported('throws with ' + typeof expected)
}

function assert(value: any, message?: any) {
  if (!value) fail(message)
}
assert.ok = (value: any, message?: any) => {
  if (!value) fail(message)
}
assert.equal = (a: any, b: any, message?: any) => {
  if (!same(a, b)) fail(message)
}
assert.strictEqual = assert.equal
assert.notEqual = (a: any, b: any, message?: any) => {
  if (same(a, b)) fail(message)
}
assert.notStrictEqual = assert.notEqual
assert.deepEqual = (a: any, b: any, message?: any) => {
  if (!deep(a, b)) fail(message)
}
assert.deepStrictEqual = assert.deepEqual
assert.notDeepEqual = (a: any, b: any, message?: any) => {
  if (deep(a, b)) fail(message)
}
assert.match = (s: any, re: any, message?: any) => {
  if (typeof s !== 'string' || !re.test(s)) fail(message)
}
assert.doesNotMatch = (s: any, re: any, message?: any) => {
  if (typeof s !== 'string' || re.test(s)) fail(message)
}
assert.fail = (message?: any) => fail(message)
assert.throws = (fn: any, expected?: any, message?: any) => {
  let threw = false
  let err: any
  try {
    fn()
  } catch (e) {
    threw = true
    err = e
  }
  if (!threw) fail(message)
  if (typeof expected === 'string') return
  if (!matchesExpected(err, expected)) throw err
}
assert.doesNotThrow = (fn: any, _e?: any, _m?: any) => {
  fn()
}
assert.rejects = async (p: any, expected?: any, message?: any) => {
  let threw = false
  let err: any
  try {
    await (typeof p === 'function' ? p() : p)
  } catch (e) {
    threw = true
    err = e
  }
  if (!threw) fail(message)
  if (typeof expected === 'string') return
  if (!matchesExpected(err, expected)) throw err
}
assert.doesNotReject = async (p: any, _e?: any, _m?: any) => {
  await (typeof p === 'function' ? p() : p)
}

export default assert
