// String.fromCodePoint: below 0x10000 one unit, above a surrogate pair; a bad code point throws
// a RangeError naming it.
export function main(log) {
  log.push(String.fromCodePoint(72, 105, 0x1f600, 0x10ffff, 0))
  log.push(String.fromCodePoint(0x1f600).length, String.fromCodePoint().length)
  log.push(String.fromCodePoint('65', 66.0))
  for (const bad of [-1, 0x110000, 1.5, NaN, Infinity, 'x']) {
    try {
      String.fromCodePoint(bad)
      log.push('no throw')
    } catch (e) {
      log.push(e instanceof RangeError, e.message)
    }
  }
}
