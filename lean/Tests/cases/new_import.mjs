// expect: OUTSIDE call to new:node:net#BlockList
// `new` on an imported constructor is a call into untranslated code named new:<module>#<name>
// (this harness answers no such call, so the run stops there, outside the model).
import { BlockList } from 'node:net'
export function main(log) {
  log.push('before')
  const b = new BlockList()
  log.push(['after', typeof b])
}
