// Returning a promise from an async function takes extra ticks; returning a value does not.
export function main(log) {
  const p = Promise.resolve(1)
  async function viaValue() { return 'value' }
  async function viaPromise() { return p }
  async function viaAwait() { return await p }
  viaPromise().then((v) => log.push(['viaPromise', v]))
  viaAwait().then((v) => log.push(['viaAwait', v]))
  viaValue().then((v) => log.push(['viaValue', v]))
  Promise.resolve().then(() => log.push('t1')).then(() => log.push('t2')).then(() => log.push('t3')).then(() => log.push('t4'))
  return 'sync'
}
