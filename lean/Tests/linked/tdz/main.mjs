// Reading an import before the exporter's declaration ran: a ReferenceError (temporal dead zone).
import { early } from './b.mjs'
export function main(log) {
  log.push(['early', early])
}
