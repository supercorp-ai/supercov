// for await over sync iterables: ticks per step against promise chains, rejections, throws.
export function main(log) {
  async function walk(xs) {
    for await (const x of xs) {
      log.push(['got', x])
      if (x === 'skip') continue
    }
    log.push('walk done')
  }
  async function failing() {
    try {
      for await (const x of [1, Promise.reject('bad'), 3]) log.push(['f', x])
    } catch (e) { log.push(['caught', e]) }
  }
  async function throwing() {
    try {
      for await (const x of [1, 2]) { log.push(['t', x]); throw new Error('stop') }
    } catch (e) { log.push(['thrown', e.message]) }
  }
  walk([1, Promise.resolve(2), 'skip', 4])
  failing()
  throwing()
  Promise.resolve().then(() => log.push('a1')).then(() => log.push('a2')).then(() => log.push('a3')).then(() => log.push('a4')).then(() => log.push('a5')).then(() => log.push('a6'))
}
