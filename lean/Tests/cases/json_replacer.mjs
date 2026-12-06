// JSON.stringify with a replacer function or key list, indentation, and toJSON alongside them; a bigint literal
// in a branch that does not run leaves its function translated.
export function main(log) {
  const o = { a: 1, re: /x+/g, nested: { b: [1, 'two', undefined], skip: 'gone' }, e: new Error('m') }
  log.push(JSON.stringify(o, (key, value) => (value instanceof RegExp ? value.toString() : key === 'skip' ? undefined : value)))
  log.push(JSON.stringify({ a: 1, b: [1, { c: 2 }], d: {} , e: [] }, null, 2))
  log.push(JSON.stringify({ a: 1, b: 2, c: { a: 3, z: 4 } }, ['a', 'c']))
  log.push(JSON.stringify([{ x: 1 }], null, '--'))
  log.push(JSON.stringify({ when: { toJSON: (k) => `at ${k}` } }, null, 0))
  const keys = []
  JSON.stringify({ p: { q: 1 } }, function (k, v) { keys.push([k, typeof this]); return v })
  log.push(keys)
  const big = (windows) => (windows ? 1n > 0n : 'no bigint')
  log.push(big(false))
}
