// A `const` in a for loop head: a binding the loop never assigns, one per iteration for closures.
export function main(log) {
  const out = []
  for (const end = 3, start = 10; out.length < end; ) out.push(start + out.length)
  log.push(out)
  const fns = []
  for (const k = 'x'; fns.length < 2; ) fns.push(() => k + fns.length)
  log.push(fns.map((f) => f()))
}
