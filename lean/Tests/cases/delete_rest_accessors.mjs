// delete, object rest patterns, getters and setters in object literals.
export function main(log) {
  const o = { a: 1, b: 2, c: 3 }
  log.push([delete o.b, Object.keys(o), delete o.zz, 'b' in o])
  const { a, ...rest } = { a: 1, b: 2, c: 3 }
  log.push([a, rest])
  const pick = ({ name, ...others }) => [name, Object.keys(others)]
  log.push(pick({ name: 'n', x: 1, y: 2 }))
  let hits = 0
  const acc = {
    base: 2,
    get double() { hits++; return this.base * 2 },
    set double(v) { this.base = v / 2 },
  }
  log.push([acc.double, (acc.double = 10), acc.base, acc.double, hits])
  const gone = (() => { let alive = true; return { stop() { alive = false }, get gone() { return !alive } } })()
  log.push(gone.gone); gone.stop(); log.push(gone.gone)
  log.push(computed())
}
export function computed(log) {
  const key = 'b'
  const { [key]: picked, ...others } = { a: 1, b: 2, c: 3 }
  return [picked, others]
}
