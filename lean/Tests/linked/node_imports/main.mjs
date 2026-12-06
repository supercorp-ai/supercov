// Node imports in a linked program, direct and re-exported, reach the platform models.
import { base, eol, pathJoin, nodePath } from './util.mjs'
import * as path from 'node:path'
export function main(log) {
  log.push([base('/a/b.txt'), JSON.stringify(eol), pathJoin('a', '..', 'b'), nodePath.sep])
  log.push([path.dirname('/x/y/z'), typeof nodePath, nodePath.join === undefined])
}
