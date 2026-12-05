// Assignments and updates inside expressions, evaluation order, logical assignment.
export function main(log) {
  let i = 0
  let done
  const order = []
  const at = (tag, v) => { order.push(tag); return v }
  const xs = [10, 20, 30]
  log.push([xs[i++], xs[i++], i, ++i, i--, i])
  const p = new Promise((resolve) => (done = resolve))
  done('resolved')
  p.then((v) => log.push(['done', v]))
  let a, b
  log.push([(a = b = 3), a + b])
  const o = { n: 1, s: '5' }
  at('obj', o)[at('key', 'n')] += at('rhs', 2)
  log.push([o.n, order])
  o.s++
  log.push([o.s, typeof o.s])
  let x = null
  let calls = 0
  const f = () => { calls++; return 'computed' }
  log.push([(x ??= f()), (x ??= f()), calls, (x ||= 'no'), (x &&= 'yes'), x])
  let y = 0
  y ||= 7
  y &&= y * 2
  log.push(y)
  class C { #n = 0; static s = 0; bump() { return [this.#n++, ++this.#n, (C.s += 5)] } }
  log.push(new C().bump())
  let k = 'a'
  for (let j = 0, m = 10; j < 3; j++, m--) k += m
  log.push(k)
}
