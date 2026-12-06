// Destructuring assignment: arrays with holes, rest and defaults; objects with renamed,
// computed, defaulted and rest targets; members and private-free `this` targets; the
// expression's value is the right side; null throws.
export function main(log) {
  let a, b, c, rest
  ;[a, , b = 7, ...rest] = [1, 2, undefined, 4, 5]
  log.push([a, b, rest])
  const o = { x: 1, y: 2, z: 3, w: 4 }
  const k = 'z'
  let x, y2, zz, q, others
  ;({ x, y: y2, [k]: zz, q = 'dq', ...others } = o)
  log.push([x, y2, zz, q, others])
  const box = {}
  const v = ({ x: box.first, y: box['second'] } = o)
  log.push([box, v === o])
  ;[a, b] = [b, a]
  log.push([a, b])
  const self = new Holder()
  self.reset({ handlers: { h: 1 }, aliasMap: { m: 2 } })
  log.push([self.handlers, self.aliasMap])
  try {
    ;({ c } = null)
    log.push('no throw')
  } catch (e) {
    log.push(e instanceof TypeError)
  }
  let cmd = ['serve', 's', 'srv']
  let aliases = []
  ;[cmd, ...aliases] = cmd
  log.push([cmd, aliases, c])
}
class Holder {
  reset(frozen) {
    ;({ handlers: this.handlers, aliasMap: this.aliasMap } = frozen)
  }
}
