// Rejections, try/catch/finally across awaits, async throw before the first await.
export function main(log) {
  async function fails(x) {
    if (x > 1) throw new Error('big ' + x)
    await null
    throw new TypeError('late ' + x)
  }
  async function guarded(x) {
    try {
      log.push(['try', x])
      await fails(x)
      log.push('unreachable')
    } catch (e) {
      log.push(['caught', x, e.name, e.message])
      return 'recovered ' + x
    } finally {
      log.push(['finally', x])
    }
  }
  guarded(1).then((v) => log.push(['g1', v]))
  guarded(2).then((v) => log.push(['g2', v]))
  fails(5).catch((e) => log.push(['direct', e.message]))
  Promise.reject('plain').then(() => log.push('no'), (r) => log.push(['onRejected', r]))
  const p = (async () => { await 1; return 7 })()
  p.finally(() => log.push('fin')).then((v) => log.push(['after finally', v]))
  Promise.reject(3).finally(() => log.push('fin2')).catch((r) => log.push(['after finally rejected', r]))
}
