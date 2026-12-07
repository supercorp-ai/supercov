// Map and Set forEach while the callback deletes and adds entries: deleted entries are skipped,
// added ones visited, a key deleted and added again is visited again at the end.
export function main(log) {
  const m = new Map([['a', 1], ['b', 2], ['c', 3]])
  const seen = []
  m.forEach((v, k) => {
    seen.push(k)
    if (k === 'a') m.delete('b')
    if (k === 'c' && !m.has('d')) m.set('d', 4)
  })
  log.push(seen)
  const s = new Set([1, 2, 3])
  const order = []
  let readded = false
  s.forEach((x) => {
    order.push(x)
    if (x === 1 && !readded) {
      readded = true
      s.delete(1)
      s.add(1)
    }
    if (x === 2) s.delete(2)
  })
  log.push(order)
  const t = new Set(['x', 'y'])
  const all = []
  t.forEach((x) => {
    all.push(x)
    t.delete(x)
  })
  log.push([all, t.size])
}
