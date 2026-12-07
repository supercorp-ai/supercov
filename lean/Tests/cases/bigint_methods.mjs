// A bigint's own methods: toString (decimal, or a radix from 2 to 36) and valueOf.
export function main(log) {
  const ticks = (ms) => (BigInt(ms) * 10000n + 621355968000000000n).toString()
  log.push(ticks(1700000000000), (255n).toString(16), (-255n).toString(2), (1295n).toString(36))
  log.push((0n).toString(7), (12345678901234567890n).toString(), (5n).valueOf() === 5n)
  try {
    (5n).toString(1)
  } catch (e) {
    log.push(e instanceof RangeError, e.message)
  }
}
