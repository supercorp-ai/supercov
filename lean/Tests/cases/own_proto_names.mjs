// Own properties named like Object.prototype's members: a schema's `constructor` key, a
// header map's `toString` entry. Read, enumerated, copied and serialized as any other key.
export function main(log) {
  const o = { constructor: { kind: 'schema' }, name: 'x' }
  log.push(o.constructor.kind, Object.keys(o), JSON.stringify(o))
  const h = {}
  h.toString = 'text/plain'
  h.valueOf = 1
  log.push(h.toString, h.valueOf, 'toString' in h, Object.keys(h).includes('valueOf'))
  const c = { ...o, hasOwnProperty: 2 }
  log.push(Object.entries(c).length, c.hasOwnProperty, JSON.stringify(c))
}
