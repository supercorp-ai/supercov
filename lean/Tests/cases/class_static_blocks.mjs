// `static {}` blocks run with the static fields in source order, `this` the class; `new.target`
// in a constructor is the class `new` was applied to.
export function main(log) {
  const seen = []
  class A {
    static x = (seen.push('x'), 1)
    static { seen.push('block ' + this.x); this.y = this.x + 1 }
    static z = (seen.push('z'), this.y * 10)
    static { let local = 5; const f = () => this.z + local; seen.push('second ' + f()) }
    static {}
  }
  log.push(seen, [A.x, A.y, A.z])
  class Base {
    constructor() { this.made = new.target === Base ? 'base' : 'derived'; this.same = new.target === this.constructor }
  }
  class Derived extends Base {
    static { this.tag = 'D' }
    constructor() { super(); this.kind = new.target.tag }
  }
  const b = new Base(), d = new Derived()
  log.push([b.made, b.same, d.made, d.same, d.kind])
}
