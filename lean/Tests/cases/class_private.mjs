// Private fields and methods, brand checks, static privates.
export function main(log) {
  class Counter {
    #count = 0
    static #made = 0
    #step
    constructor(step) { this.#step = step; Counter.#made++ }
    #bump() { this.#count += this.#step; return this.#count }
    tick() { this.#bump(); return this.#bump() }
    get count() { return this.#count }
    static made() { return Counter.#made }
    static isCounter(x) { return #count in x }
    same(o) { return o.#step === this.#step }
  }
  const a = new Counter(2)
  const b = new Counter(3)
  log.push([a.tick(), a.tick(), b.tick(), a.count, Counter.made()])
  log.push([Counter.isCounter(a), Counter.isCounter({}), a.same(b), Object.keys(a)])
  try { a.same({}) } catch (e) { log.push(['brand', e instanceof TypeError]) }
}
