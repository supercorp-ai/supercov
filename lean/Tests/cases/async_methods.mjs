// Async methods and arrows using this; awaiting inside conditions and arguments.
export function main(log) {
  class Store {
    items = []
    async add(x) {
      if ((await this.check(x)) && x !== 0) {
        this.items.push(await Promise.resolve(x * 2))
      }
      return this.items.length
    }
    async check(x) { return x >= 0 }
    run(xs) {
      return Promise.all(xs.map(async (x) => { const n = await this.add(x); log.push(['added', x, n]); return n }))
    }
  }
  const s = new Store()
  s.run([1, -1, 2, 0]).then((ns) => log.push(['done', ns, s.items]))
}
