// `new RegExp` from a string (escapes as a string literal writes them) or from another regex.
export function main(log) {
  const escaped = 'a.b'.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const r = new RegExp(`^${escaped}$`, 'i')
  log.push([r.test('A.B'), r.test('axb'), r.source, r.flags])
  const digits = new RegExp('\\d+', 'g')
  log.push(['a1b22'.match(digits), digits.source])
  const copy = new RegExp(digits)
  log.push([copy.flags, copy.source, copy === digits])
  log.push([new RegExp(r, 'g').flags, new RegExp('x').test('yxz')])
}
