import * as p from 'node:path'
import os from 'node:os'
export { join as pathJoin } from 'node:path'
export * as nodePath from 'node:path'
export const eol = os.EOL
export function base(f) { return p.basename(f) }
