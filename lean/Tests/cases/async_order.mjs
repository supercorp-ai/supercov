// The classic ordering puzzle: async functions, awaits, then-chains and a resolved promise.
export function main(log) {
  async function async1() {
    log.push('async1 start')
    await async2()
    log.push('async1 end')
  }
  async function async2() {
    log.push('async2')
  }
  log.push('script start')
  async1()
  new Promise((resolve) => {
    log.push('promise1')
    resolve()
  }).then(() => log.push('promise2'))
    .then(() => log.push('promise3'))
    .then(() => log.push('promise4'))
  log.push('script end')
}
