// Writing an array's length shrinks it: the elements past the new length are gone.
export function main(log) {
  const a = [1, 2, 3]
  a.length = 0
  log.push(a.length, a)
  const b = [1, 2, 3]
  b.length = 1
  log.push(b)
  const c = []
  const push = (x) => c.push(x)
  push('x')
  c.length = 0
  push('y')
  log.push(c)
}
