// Runs a test case in Node: `main(log)`, then everything queued (one macrotask later), and prints
// the log as JSON with how `main` ended appended last. The Lean side does the same with
// `callExportDrained`.
import { pathToFileURL } from 'node:url'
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
