// new on built-ins the library models, and Map/Set from classes.
export function main(log) {
  class Registry {
    #items = new Map()
    add(k, v) { this.#items.set(k, v); return this }
    get size() { return this.#items.size }
    keys() { return [...this.#items.keys()] }
  }
  const r = new Registry().add('a', 1).add('b', 2).add('a', 3)
  log.push([r.size, r.keys(), new Set([1, 1, 2]).size])
  try { null.x } catch (e) { log.push('type error') }
}
