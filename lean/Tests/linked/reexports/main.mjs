// Named, default, namespace and star imports through re-export chains; live bindings.
import shout, { count, bump as inc, Counter } from './lib.mjs'
import * as all from './barrel.mjs'
import { renamed, nsAgain } from './barrel.mjs'
export function main(log) {
  log.push(['default', shout('hi')])
  log.push(['live', count])
  inc(); inc()
  log.push(['live after bump', count, all.count])
  log.push(['star', all.twice(4), renamed(1), nsAgain.count])
  const c = new Counter(5)
  log.push(['class across modules', c.next(), c instanceof all.Counter, typeof all.default])
  log.push(['same function', inc === all.bump, all.helperValue])
}
