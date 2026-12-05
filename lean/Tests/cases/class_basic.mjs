// Fields, constructor, methods, accessors, static members, instanceof, key order.
export function main(log) {
  class Point {
    x = 0
    y
    static count = 0
    static origin() { return new Point(0, 0) }
    constructor(x, y) {
      log.push(['ctor sees fields', this.x, this.y])
      this.x = x
      this.y = y
      Point.count++
    }
    get norm1() { return Math.abs(this.x) + Math.abs(this.y) }
    set both(v) { this.x = v; this.y = v }
    add(o) { return new Point(this.x + o.x, this.y + o.y) }
    toJSON2() { return [this.x, this.y] }
  }
  const p = new Point(1, -2)
  const q = p.add(new Point(3, 4))
  log.push(['q', q.x, q.y, q.norm1, Object.keys(q)])
  q.both = 7
  log.push(['both', q.x, q.y, q.norm1, JSON.stringify(q)])
  log.push(['static', Point.count, Point.origin().x, Point.count])
  log.push(['instanceof', p instanceof Point, {} instanceof Point, typeof Point])
  log.push(['methods are not own', Object.keys(p), 'add' in p, p.hasOwn])
  try { Point(1, 2) } catch (e) { log.push(['call without new', e instanceof TypeError]) }
}
