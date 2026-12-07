// `console` for programs run in Lean: lines formatted as `util.format` does, written to the
// running instance's `process.stdout` / `process.stderr` (a spawned child's pipes, or the test
// process's kept output).
import { defineGlobal } from 'lean:prim'
import { format } from 'node:util'

const out = (...args) => {
  process.stdout.write(format(...args) + '\n')
}
const err = (...args) => {
  process.stderr.write(format(...args) + '\n')
}

defineGlobal('console', { log: out, info: out, debug: out, error: err, warn: err, trace: err })
