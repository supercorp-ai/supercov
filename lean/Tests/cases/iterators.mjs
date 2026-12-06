// keys/values/entries of arrays, maps and sets are iterators: `next()` steps them, and spread or
// `for … of` reads what they have not yielded yet.
export function main(log) {
  const pending = new Set(['a', 'b', 'c'])
  log.push(pending.values().next().value)
  const m = new Map([[1, 'one'], [2, 'two']])
  const it = m.keys()
  log.push([it.next(), [...it], it.next().done])
  const e = ['x', 'y'].entries()
  log.push([e.next().value, [...e]])
  for (const [k, v] of new Set([5]).entries()) log.push([k, v])
  log.push([...m.values()].map((v, i) => v + i))
}
