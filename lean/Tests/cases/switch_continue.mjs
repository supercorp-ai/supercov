// `continue` inside a switch continues the loop around it, through nested switches; a loop
// inside a switch keeps its own `continue`; `substr`.
export function main(log) {
  const out = []
  for (let i = 0; i < 6; i++) {
    switch (i % 3) {
      case 0:
        continue
      case 1:
        out.push('one' + i)
        break
      default:
        switch (i) {
          case 5:
            continue
        }
        out.push('two' + i)
    }
    out.push('after' + i)
  }
  log.push(out)
  const seen = []
  let n = 0
  while (n < 4) {
    n++
    switch (n) {
      case 2: {
        for (const x of [1, 2, 3]) {
          if (x === 2) continue
          seen.push('x' + x)
        }
        continue
      }
    }
    seen.push(n)
  }
  log.push(seen)
  const kinds = []
  for (const k of ['a', 'b', 'c']) {
    switch (k) {
      case 'b':
        continue
      default:
        kinds.push(k)
    }
  }
  log.push(kinds)
  log.push(['abcdef'.substr(1, 3), 'abcdef'.substr(-2), 'abcdef'.substr(2), 'abcdef'.substr(4, 10), 'abc'.substr(1, -1)])
}
