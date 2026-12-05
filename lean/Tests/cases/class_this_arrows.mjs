// Arrows capture this (in methods, constructors and field initialisers); class expressions.
export function main(log) {
  class Emitter {
    handlers = []
    onEvent = (x) => this.handlers.map((h) => h.call(this, x))
    constructor(name) {
      this.name = name
      this.later = () => this.name.toUpperCase()
    }
    on(h) { this.handlers.push(h); return this }
    fire(x) { return [1, 2].map((i) => this.onEvent(x + i)) }
  }
  const e = new Emitter('em').on(function (x) { return this.name + x })
  log.push(e.fire(10))
  log.push(e.later())
  const Named = class Inner {
    static who() { return Inner.label }
    static label = 'inner'
  }
  log.push([Named.who(), typeof Named])
  const make = (base) => class extends base { hello() { return 'hello from ' + super.hello() } }
  class Base { hello() { return 'base' } }
  const Mixed = make(Base)
  log.push(new Mixed().hello())
  function outer() { return [1].map(() => typeof this) }
  log.push(outer())
}
