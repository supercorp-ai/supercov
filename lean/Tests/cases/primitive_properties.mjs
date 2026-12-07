// Reads the model answers without a value of its own: absent properties of strings, numbers and
// arrays (`x.then` in an isPromise check, `xs[-1]`), Object.keys of primitives,
// Number.isSafeInteger, and `new Array(n).fill(v)`.
export function main(log) {
  log.push(codePoints())
  const isPromise = (p) => !!p && !!p.then && typeof p.then === 'function'
  log.push([isPromise('abc'), isPromise(3), isPromise([1]), isPromise(true), isPromise(Promise.resolve(1))])
  const xs = [1, 2, 3]
  log.push([xs[-1], xs[1.5], xs[7], 'ab'[5], 'ab'.nope, (5).nope])
  log.push([Object.keys('abc'), Object.values('hi'), Object.entries('ok'), Object.keys(5), Object.keys(true)])
  log.push([Number.isSafeInteger(2 ** 53 - 1), Number.isSafeInteger(2 ** 53), Number.isSafeInteger(1.5), Number.isSafeInteger('1')])
  const spaces = new Array(4).fill(0).map((_, i) => ' '.repeat(i))
  log.push([spaces, new Array(2, 3), new Array(), new Array('x'), new Array(0)])
  try {
    Object.keys(undefined)
  } catch (e) {
    log.push(e instanceof TypeError)
  }
}
export function codePoints() {
  const s = 'a\u00e9\u{1F600}' + '\u{1F601}'.slice(0, 1) + 'x'
  return [0, 1, 2, 3, 4, 5, 6, -1, -0.5, 1.9, NaN, '2'].map((i) => s.codePointAt(i))
}
