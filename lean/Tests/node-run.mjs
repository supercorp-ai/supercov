// Runs a test case in Node: `main(log)`, then everything queued (one macrotask later), and prints
// the log as JSON with how `main` ended appended last. The Lean side does the same with
// `callExportDrained`.
import { pathToFileURL } from 'node:url'
import fs from 'node:fs'
// The text of an error's stack frames is not in the model: util.inspect prints them as one opaque
// line. A case that prints errors asks Node for stacks of that shape (the first line, then that
// line) so the rest of what it prints compares exactly.
if (fs.readFileSync(process.argv[2], 'utf8').includes('// node: opaque stack frames'))
  Error.prepareStackTrace = (err) => `${Error.prototype.toString.call(err)}\n    at <frames not modelled>`
const m = await import(pathToFileURL(process.argv[2]).href)
const log = []
let end
try {
  const r = m.main(log)
  end = ['returned', r instanceof Promise ? 'promise' : r ?? null]
} catch (e) {
  end = ['threw', e instanceof Error ? e.name + ': ' + e.message : e]
}
await new Promise((r) => setTimeout(r, 0))
log.push(end)
console.log(JSON.stringify(log))
