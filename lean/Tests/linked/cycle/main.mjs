// A cycle: evaluation order follows the import graph depth first; functions are hoisted across it.
import { a, aLog, callB } from './a.mjs'
export function main(log) {
  log.push(['a', a, aLog])
  log.push(['a calls b calls a', callB(3)])
}
