// `Array(...)` called without `new` is `new Array(...)`: a length, or the elements.
export function main(log) {
  const a = Array(3).fill(['x', 1])
  log.push([a.length, JSON.stringify(a)])
  log.push([JSON.stringify(Array(0)), JSON.stringify(Array(1, 2)), JSON.stringify(Array('a'))])
  try {
    Array(-1)
  } catch (e) {
    log.push([e instanceof RangeError, e.message])
  }
}
