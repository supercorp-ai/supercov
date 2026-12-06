// Namespace, default and renamed imports of Node modules reach the platform models.
import * as path from 'node:path'
import os from 'node:os'
import url from 'url'
import { isIP as ipKind, BlockList as BL } from 'node:net'
import * as net from 'node:net'
export function main(log) {
  log.push([path.join('/a', 'b', '../c'), path.sep, path.posix.sep, path.basename('/x/y.txt', '.txt')])
  log.push([JSON.stringify(os.EOL), url.fileURLToPath('file:///tmp/a%20b'), url.format(new URL('http://h/p?q'))])
  log.push([ipKind('1.2.3.4'), net.isIP('::1'), net.isIPv4('x'), typeof net])
  const bl = new BL()
  bl.addAddress('10.0.0.1')
  log.push([bl.check('10.0.0.1'), new net.BlockList().check('10.0.0.1')])
  log.push([path === undefined, os.EOL === '\n', ipKind == null, path.join === undefined])
}
