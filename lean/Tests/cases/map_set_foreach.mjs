// Map and Set forEach: value, key and collection; entries added during the walk are visited;
// thisArg; a value changed during the walk is seen.
export function main(log) {
  const m = new Map([['a', 1], ['b', 2]])
  const out = []
  m.forEach(function (v, k, coll) {
    out.push(`${k}=${v} ${coll === m} ${this === undefined ? 'u' : this.tag}`)
    if (k === 'a') {
      m.set('c', 3)
      m.set('b', 20)
    }
  }, { tag: 't' })
  log.push(out)

  const s = new Set([1, 2])
  const seen = []
  s.forEach((v, k, coll) => {
    seen.push([v, k, coll === s])
    if (v < 4) s.add(v + 2)
  })
  log.push(seen)

  let count = 0
  new Map().forEach(() => count++)
  new Set().forEach(() => count++)
  log.push(count)
}
