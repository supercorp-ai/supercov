// `new` on an imported constructor: a call into untranslated code named new:<module>#<name>,
// which the platform models answer for node:net's BlockList (anything else goes to Ext).
import { BlockList } from 'node:net'
export function main(log) {
  log.push('before')
  const b = new BlockList()
  b.addAddress('10.0.0.1')
  log.push(['after', typeof b, b.check('10.0.0.1'), b.check('10.0.0.2')])
}
