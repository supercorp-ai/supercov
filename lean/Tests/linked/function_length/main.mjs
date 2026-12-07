// A function's `length`: its parameters before the first default or rest, across modules.
import { handlers } from './handlers.mjs'

function two(a, b) {
  return a + b
}

export function main(log) {
  const lengths = handlers.map((h) => h.length)
  log.push([two.length, ((a, b = 1, c) => a).length, ((...rest) => rest).length, lengths])
  class C {
    m(x, y, z) {
      return x
    }
  }
  log.push(new C().m.length)
}
