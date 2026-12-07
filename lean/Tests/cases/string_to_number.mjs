// StringToNumber: fractions and exponents (correctly rounded), long integers, radix prefixes,
// Infinity, whitespace, and the forms that are NaN.
export function main(log) {
  const xs = ['1.5', '1e3', ' 0x1F ', '0b101', '0o17', 'Infinity', '-Infinity', '+Infinity',
    '1.7976931348623157e308', '1.8e308', '12345678901234567890', '.5', '5.', '+.5e-3', '-0',
    '0.1', '2.2250738585072014e-308', '5e-324', '1_0', '1e', '0x', '--1', '\n42\t', 'infinity']
  log.push(xs.map((x) => Number(x)))
  log.push([+'3.25', '2.5' * 2, '1e2' - 1, String(1 / Number('-0'))])
}
