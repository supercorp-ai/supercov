// A closure reaches a `const`, `let` or class declared later in its block; reading it before
// the declaration runs throws (its dead zone).
export function main(log) {
  const early = () => later + 1
  let caught
  try {
    early()
  } catch (e) {
    caught = e instanceof ReferenceError
  }
  const later = 41
  log.push([caught, early()])
  function outer() {
    const run = () => stop()
    const stop = () => (stopped ??= 'stopped once')
    let stopped
    return [run(), run()]
  }
  log.push(outer())
  const make = () => new Later(2)
  class Later {
    constructor(n) {
      this.n = n
    }
  }
  log.push([make().n])
  for (const x of [1, 2]) {
    const show = () => y * x
    const y = 10
    log.push(show())
  }
}
