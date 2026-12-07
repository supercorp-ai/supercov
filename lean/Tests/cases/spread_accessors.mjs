// Object spread and object rest call each own enumerable getter, in key order (CopyDataProperties).
export function main(log) {
  let calls = []
  const src = {
    a: 1,
    get b() { calls.push('b'); return this.a + 1 },
    c: 3,
    get d() { calls.push('d'); return 'dee' },
  }
  const copy = { ...src }
  log.push([Object.keys(copy), copy.b, copy.d, calls])
  // a data property replaced by a getter keeps its place; a later delete keeps the rest in order
  const r = { x: 1, y: 2, z: 3, get y() { return 'why' } }
  delete r.x
  r.w = 4
  log.push(Object.keys({ ...r }), { ...r })
  // a getter, then a data property of the same name: the data property, in the getter's place
  log.push(Object.keys({ ...{ p: 0, get q() { return 1 }, r: 2, q: 'data' } }))
  // object rest
  calls = []
  const { a, ...rest } = src
  log.push([a, rest, calls])
  // a getter that throws stops the spread
  try { ({ ...{ ok: 1, get bad() { throw new Error('boom') } } }) } catch (e) { log.push(e.message) }
  // an object with an accessor spread over existing keys
  log.push({ b: 'old', z: 0, ...src })
}
