// A `for (let …)` variable a closure captures is a fresh binding per iteration: closures made in
// an iteration see that iteration's value, including writes the body makes after capturing.
// `arguments` is the array of a function's actual arguments.
export function main(log) {
  const fs = []
  for (let i = 0; i < 3; i++) {
    fs.push(() => i)
    if (i === 1) i += 0.5
  }
  log.push(fs.map((f) => f()))
  const gs = []
  for (let i = 0, j = 10; i < 2; i++, j--) gs.push(() => [i, j])
  log.push(gs.map((g) => g()))
  const hs = []
  for (let k = 0; k < 4; ) { hs.push(() => k); k += 2 }
  log.push(hs.map((h) => h()))
  log.push([count(), count(1, 2, 3), first('a', 'b'), [].slice.call([4, 5, 6], 1)])
}
function count() {
  return arguments.length
}
function first() {
  const args = [].slice.call(arguments)
  return args.length > 0 ? args[0] : null
}
