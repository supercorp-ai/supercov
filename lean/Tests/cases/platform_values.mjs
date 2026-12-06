// Imported non-function values the platform models, and equality on imports.
import { sep, delimiter } from 'node:path'
import { EOL } from 'node:os'
import { isIP } from 'node:net'
export function main(log) {
  log.push([sep, delimiter, JSON.stringify(EOL), sep.length, 'a' + sep + 'b', sep === '/'])
  log.push([isIP === undefined, isIP == null, isIP !== null, undefined !== isIP])
  log.push([JSON === undefined, Math == null, null === process, URL === 'URL'])
  switch (sep) { case '\\': log.push('win'); break; case '/': log.push('posix'); break }
}
