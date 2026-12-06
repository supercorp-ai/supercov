// Optional chains: a nullish link ends the whole chain; a call `f?.()` tests the function, not
// its receiver; each part is evaluated once, left to right; a captured const is in scope in its
// own initializer's closures.
export function main(log) {
  const order = []
  const at = (tag, v) => { order.push(tag); return v }
  const none = undefined
  const box = { inner: { list: [1, 2, 3], f() { return this.list.length } }, g: null }
  log.push([none?.a.b.c, none?.a().b, none?.[at('key', 'k')].x, order.length])
  log.push([box.inner?.list.map((x) => x * 2), box.missing?.list.forEach((x) => x)])
  log.push([box.inner.f?.(), box.g?.(), box.inner?.f(), box.h?.().x])
  log.push([at('o', box)?.inner[at('k', 'list')]?.length, order])
  const arr = [box, null]
  log.push(arr.map((b) => b?.inner?.list?.[0] ?? 'none'))
  log.push([(none?.a)?.b, box?.['inner']?.['list']?.[2]])
  const counted = { n: 0, get next() { this.n++; return this } }
  log.push([counted.next?.next?.n])
  const t = { stop: () => log.push(['stopped', typeof t]) }
  t.stop()
}
