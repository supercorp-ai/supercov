// Echoes each stdin line on stdout as `echo <line>` with its parent's pid, and exits 0 at the
// line `quit` (or at the end of its input).
import { createInterface } from 'node:readline'
createInterface({ input: process.stdin }).on('line', (line) => {
  if (line === 'quit') process.exit(0)
  process.stdout.write(`echo ${line} ppid-ok=${process.ppid > 0}\n`)
  process.stderr.write(`err ${line}\n`)
})
