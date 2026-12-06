// node:fs for programs run in Lean: reads of files the harness snapshotted before the run (the
// project's package.json). Nothing is written; any other call is outside the model.
import { readFile as snapshot, outside } from 'lean:prim'

function absolute(path) {
  const p = typeof path === 'string' ? path : path instanceof URL ? path.pathname : String(path)
  if (p.startsWith('file://')) return new URL(p).pathname
  return p.startsWith('/') ? p : process.cwd() + '/' + p
}

export function readFileSync(path, options) {
  const text = snapshot(absolute(path))
  if (text === undefined) outside(`readFileSync of a file not snapshotted: ${path}`)
  const encoding = typeof options === 'string' ? options : options !== undefined && options !== null ? options.encoding : undefined
  return encoding === undefined || encoding === null ? Buffer.from(text) : text
}

export function existsSync(path) {
  if (snapshot(absolute(path)) !== undefined) return true
  outside(`existsSync of a file not snapshotted: ${path}`)
}

export default { readFileSync, existsSync }
