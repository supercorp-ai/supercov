// Block-scoped names that shadow an enclosing local (let, catch parameters, a for-loop variable
// next to a later block): distinct variables, as JavaScript has them.
export function main(log) {
  let x = 1
  { let x = 2; x += 1; log.push(x) }
  try { throw 1 } catch (e) { try { throw 2 } catch (e) { e += 1; log.push(e) } log.push(e) }
  log.push(x)
  more(log)
}
export function more(log) {
  const fs = []
  let i = 10
  for (let i = 0; i < 2; i++) { let i2 = i; fs.push(() => i2 * 2) }
  { const i = 'inner'; log.push(i) }
  log.push([i, fs.map((f) => f())])
}
