// Set.prototype / Map.prototype methods read as values, called with `.call`, replaced (as a test's
// mock does) and put back.
export function main(log) {
  const add = Set.prototype.add
  const s = new Set()
  add.call(s, 1)
  log.push([s.has(1), s.size, typeof add, Set.prototype.add === add])
  const seen = []
  Set.prototype.add = function (v) {
    seen.push(v)
    return add.call(this, v * 10)
  }
  const t = new Set([7])
  t.add(2)
  s.add(3)
  log.push([seen, [...t], [...s], Set.prototype.add === add])
  Set.prototype.add = add
  t.add(4)
  log.push([seen, [...t], Set.prototype.add === add])
  const get = Map.prototype.get
  const m = new Map([['k', 'v']])
  Map.prototype.get = function (k) { return 'mock ' + get.call(this, k) }
  log.push(m.get('k'))
  Map.prototype.get = get
  log.push(m.get('k'))
  try {
    add.call(m, 1)
  } catch (e) {
    log.push(e instanceof TypeError)
  }
}
