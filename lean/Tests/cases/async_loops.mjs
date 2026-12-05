// await inside loops, with break/continue/early return, mutable locals and closures.
export function main(log) {
  async function sum(xs) {
    let total = 0
    for (const x of xs) {
      if (x === 3) continue
      if (x > 5) break
      total = total + (await x)
      log.push(['added', x, total])
    }
    let i = 0
    while (i < 3) {
      i++
      if ((await i) === 2) return total * 100 + i
    }
    return total
  }
  async function counter() {
    let n = 0
    const bump = async () => { n = n + 1; await null; return n }
    const a = await bump()
    const b = await bump()
    return [a, b, n]
  }
  sum([1, 2, 3, 4, 9, 5]).then((v) => log.push(['sum', v]))
  counter().then((v) => log.push(['counter', v]))
  log.push('sync end')
}
