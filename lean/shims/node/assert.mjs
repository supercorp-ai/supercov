// node:assert/strict for programs run in Lean.
import { isClass } from 'lean:prim'
export class AssertionError extends Error {
  constructor(options) {
    super(options.message)
    this.name = 'AssertionError'
    this.code = 'ERR_ASSERTION'
    this.actual = options.actual
    this.expected = options.expected
    this.operator = options.operator
    this.generatedMessage = options.generated
  }
}

function fail(actual, expected, message, operator, defaultMessage) {
  if (message instanceof Error) throw message
  throw new AssertionError({
    message: message === undefined ? defaultMessage : message,
    actual,
    expected,
    operator,
    generated: message === undefined,
  })
}

function isBufferLike(x) {
  return typeof Buffer !== 'undefined' && Buffer.isBuffer(x)
}

function deepEq(a, b) {
  if (Object.is(a, b)) return true
  if (typeof a !== 'object' || typeof b !== 'object' || a === null || b === null) return false
  if (isBufferLike(a) || isBufferLike(b)) return isBufferLike(a) && isBufferLike(b) && a.equals(b)
  if (Array.isArray(a) !== Array.isArray(b)) return false
  if (a instanceof Error || b instanceof Error) {
    if (!(a instanceof Error && b instanceof Error)) return false
    if (a.name !== b.name || a.message !== b.message) return false
  }
  if (a instanceof Map || b instanceof Map) {
    if (!(a instanceof Map && b instanceof Map) || a.size !== b.size) return false
    for (const [k, v] of a) if (!b.has(k) || !deepEq(v, b.get(k))) return false
    return true
  }
  if (a instanceof Set || b instanceof Set) {
    if (!(a instanceof Set && b instanceof Set) || a.size !== b.size) return false
    for (const v of a) if (!b.has(v)) return false
    return true
  }
  const ka = Object.keys(a)
  const kb = Object.keys(b)
  if (ka.length !== kb.length) return false
  for (const k of ka) {
    if (!kb.includes(k)) return false
    if (!deepEq(a[k], b[k])) return false
  }
  return true
}

function show(x) {
  try {
    return typeof x === 'string' ? JSON.stringify(x) : String(x)
  } catch {
    return '<value>'
  }
}

function ok(value, message) {
  if (!value) fail(value, true, message, '==', 'The expression evaluated to a falsy value')
}

function errorMatches(error, expected) {
  if (expected === undefined) return true
  if (typeof expected === 'function') {
    // A class: the error is an instance of it (else Node calls it as a validator only if it is
    // not an Error subclass, which these are).
    if (isClass(expected)) return error instanceof expected
    return expected(error) === true
  }
  if (expected instanceof RegExp) return expected.test(String(error instanceof Error ? error.message : error)) || expected.test(String(error))
  if (typeof expected === 'object') {
    for (const k of Object.keys(expected)) {
      const want = expected[k]
      const got = error[k]
      if (want instanceof RegExp && typeof got === 'string') {
        if (!want.test(got)) return false
      } else if (!deepEq(got, want)) return false
    }
    return true
  }
  return false
}

const assert = function (value, message) {
  ok(value, message)
}
assert.ok = ok
assert.equal = (actual, expected, message) => {
  if (!Object.is(actual, expected)) fail(actual, expected, message, 'strictEqual', `Expected values to be strictly equal:\n\n${show(actual)} !== ${show(expected)}\n`)
}
assert.strictEqual = assert.equal
assert.notEqual = (actual, expected, message) => {
  if (Object.is(actual, expected)) fail(actual, expected, message, 'notStrictEqual', `Expected "actual" to be strictly unequal to: ${show(expected)}`)
}
assert.notStrictEqual = assert.notEqual
assert.deepEqual = (actual, expected, message) => {
  if (!deepEq(actual, expected)) fail(actual, expected, message, 'deepStrictEqual', 'Expected values to be strictly deep-equal')
}
assert.deepStrictEqual = assert.deepEqual
assert.notDeepEqual = (actual, expected, message) => {
  if (deepEq(actual, expected)) fail(actual, expected, message, 'notDeepStrictEqual', 'Expected "actual" not to be strictly deep-equal to "expected"')
}
assert.notDeepStrictEqual = assert.notDeepEqual
assert.match = (string, regexp, message) => {
  if (typeof string !== 'string' || !regexp.test(string)) fail(string, regexp, message, 'match', `The input did not match the regular expression ${String(regexp)}. Input:\n\n${show(string)}\n`)
}
assert.doesNotMatch = (string, regexp, message) => {
  if (typeof string === 'string' && regexp.test(string)) fail(string, regexp, message, 'doesNotMatch', `The input was expected to not match the regular expression ${String(regexp)}. Input:\n\n${show(string)}\n`)
}
assert.fail = (message) => fail(undefined, undefined, message, 'fail', 'Failed')
assert.throws = (fn, expected, message) => {
  let threw = false
  let error
  try {
    fn()
  } catch (e) {
    threw = true
    error = e
  }
  if (!threw) fail(undefined, expected, typeof expected === 'string' ? expected : message, 'throws', 'Missing expected exception.')
  if (typeof expected !== 'string' && !errorMatches(error, expected)) {
    if (typeof expected === 'function' && expected.prototype === undefined) throw error
    fail(error, expected, message, 'throws', 'The error is expected to match')
  }
}
assert.doesNotThrow = (fn, message) => {
  try {
    fn()
  } catch (e) {
    fail(e, undefined, message, 'doesNotThrow', 'Got unwanted exception.')
  }
}
assert.rejects = async (promiseOrFn, expected, message) => {
  let threw = false
  let error
  try {
    await (typeof promiseOrFn === 'function' ? promiseOrFn() : promiseOrFn)
  } catch (e) {
    threw = true
    error = e
  }
  if (!threw) fail(undefined, expected, typeof expected === 'string' ? expected : message, 'rejects', 'Missing expected rejection.')
  if (typeof expected !== 'string' && !errorMatches(error, expected)) fail(error, expected, message, 'rejects', 'The error is expected to match')
}
assert.doesNotReject = async (promiseOrFn, message) => {
  try {
    await (typeof promiseOrFn === 'function' ? promiseOrFn() : promiseOrFn)
  } catch (e) {
    fail(e, undefined, message, 'doesNotReject', 'Got unwanted rejection.')
  }
}
assert.ifError = (value) => {
  if (value !== null && value !== undefined) throw value
}
assert.AssertionError = AssertionError
assert.strict = assert

export const strict = assert
export const equal = assert.equal
export const deepEqual = assert.deepEqual
export const notEqual = assert.notEqual
export const strictEqual = assert.equal
export const deepStrictEqual = assert.deepEqual
export const match = assert.match
export const throws = assert.throws
export const notStrictEqual = assert.notStrictEqual
export const notDeepEqual = assert.notDeepEqual
export const notDeepStrictEqual = assert.notDeepStrictEqual
export const doesNotMatch = assert.doesNotMatch
export const doesNotThrow = assert.doesNotThrow
export const doesNotReject = assert.doesNotReject
const assertFail = assert.fail
export { assertFail as fail }
export const ifError = assert.ifError
export const rejects = assert.rejects
export { ok }
export default assert
