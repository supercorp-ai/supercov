// Bitwise and shift operators (ToInt32/ToUint32), exponent, compound forms.
export function main(log) {
  const vals = [0, 1, -1, 5, -5, 2147483647, 2147483648, 4294967295, 4294967296, -2147483649, 3.7, -3.7, NaN, Infinity, '12', true, null, undefined]
  for (let i = 0; i < vals.length; i++) { const v = vals[i]; log.push([i, v | 0, ~v, v >>> 0, v >> 1, v << 3, v & 6, v ^ 3]) }
  log.push([1 << 31, 1 << 32, -1 >>> 28, -16 >> 2, 2 ** 10, (-8) ** (1 / 3), 1 ** Infinity, 2 ** -1 * 4])
  let m = 0
  for (const k of [1, 2, 3]) m |= Number(k === 2) << k
  let z = 255
  z &= 15; z ^= 5; z <<= 2; z >>= 1; z >>>= 1; z **= 2; z /= 4; z %= 7
  log.push([m, z])
}
