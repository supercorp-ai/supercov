// Promise.all / allSettled / race / resolve, thenables, executor resolving twice.
export function main(log) {
  const later = (v) => new Promise((res) => { Promise.resolve().then(() => res(v)) })
  Promise.all([1, later(2), Promise.resolve(3)]).then((v) => log.push(['all', v]))
  Promise.all([later(1), Promise.reject('no'), later(3)]).then(() => log.push('x'), (r) => log.push(['all rejected', r]))
  Promise.all([]).then((v) => log.push(['all empty', v]))
  Promise.allSettled([later('a'), Promise.reject('b'), 'c']).then((v) => log.push(['allSettled', v]))
  Promise.race([later('slow'), 'fast']).then((v) => log.push(['race', v]))
  const thenable = { then(res) { log.push('thenable.then called'); res('from thenable') } }
  Promise.resolve(thenable).then((v) => log.push(['thenable', v]))
  new Promise((res, rej) => { res('first'); res('second'); rej('third') }).then((v) => log.push(['once', v]))
  new Promise(() => { throw new Error('in executor') }).catch((e) => log.push(['executor', e.message]))
  const p = Promise.resolve(5)
  log.push(['same', Promise.resolve(p) === p])
  ;(async () => { log.push(['awaited thenable', await thenable]) })()
}
