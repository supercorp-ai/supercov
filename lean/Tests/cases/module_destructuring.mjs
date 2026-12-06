// Destructuring at module level binds module variables: object and array patterns, defaults,
// computed keys and rests. Array keys/values/entries iterate as arrays.
const source = { a: 1, b: { c: [2, 3, 4] }, k: 'kv', kv: 5 }
const { a, b: { c: [first, ...others] }, missing = 'default', [source.k]: computed, ...rest } = source
let [x, , y = 9] = [7, 8]
export function main(log) {
  log.push([a, first, others, missing, computed, Object.keys(rest), x, y])
  iterators(log)
}
export function iterators(log) {
  for (const [i, x] of ['a', 'b'].entries()) log.push([i, x])
  log.push([[...[5, 6].keys()], [...[5, 6].values()]])
}
