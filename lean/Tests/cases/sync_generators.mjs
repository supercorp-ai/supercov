// Sync generators run by for-of: the loop body and the generator body interleave; a generator
// deleting from the Map it walks; break, return and throw close it (finally runs, catch is
// passed); a throw from the body reaches the loop; methods and `this`.
function* count(log, n) {
  try {
    for (let i = 0; i < n; i++) {
      log.push('yield ' + i)
      yield i
    }
    return 'done'
  } finally {
    log.push('finally')
  }
}
class Requests {
  constructor() { this.doing = new Map([[1, 'a'], [2, 'b'], [3, 'a']]) }
  *abandoned(backend) {
    for (const [id, target] of this.doing) {
      if (target !== backend) continue
      this.doing.delete(id)
      yield id
    }
  }
}
function* guarded(log) {
  try {
    yield 1
    yield 2
  } catch (e) {
    log.push('caught ' + e)
  } finally {
    log.push('guarded finally')
  }
}
function* thrower() {
  yield 1
  throw new Error('from the generator')
}
function firstOf(log) {
  for (const x of count(log, 5)) {
    if (x === 1) return x
  }
}
export function main(log) {
  for (const x of count(log, 3)) log.push('body ' + x)
  for (const x of count(log, 5)) {
    log.push('body ' + x)
    if (x === 1) break
  }
  log.push('returned ' + firstOf(log))
  const r = new Requests()
  const seen = []
  for (const id of r.abandoned('a')) seen.push(id)
  log.push(seen, [...r.doing.keys()])
  for (const x of guarded(log)) { log.push('g ' + x); break }
  try {
    for (const x of guarded(log)) { log.push('g ' + x); throw new Error('loop') }
  } catch (e) { log.push('loop threw ' + e.message) }
  try {
    for (const x of thrower()) log.push('t ' + x)
  } catch (e) { log.push('generator threw ' + e.message) }
  const gen = count(log, 1)
  log.push(typeof gen, typeof gen.next)
}
