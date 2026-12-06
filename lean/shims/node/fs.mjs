// node:fs for programs run in Lean: reads of files the harness snapshotted before the run (the
// project's package.json, the root's listing). Nothing is written; any other call is outside the model.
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

// A directory the harness listed before the run: its entry names, else undefined.
function listing(p) {
  const text = snapshot('/__lean/dir:' + (p.length > 1 && p.endsWith('/') ? p.slice(0, -1) : p))
  return text === undefined ? undefined : JSON.parse(text)
}

class Stats {
  constructor(dir) {
    this.dir = dir
  }
  isDirectory() {
    return this.dir
  }
  isFile() {
    return !this.dir
  }
  isSymbolicLink() {
    return false
  }
}

export function statSync(path) {
  const p = absolute(path)
  if (listing(p) !== undefined) return new Stats(true)
  if (snapshot(p) !== undefined) return new Stats(false)
  outside(`statSync of a path not snapshotted: ${path}`)
}

export function readdirSync(path, options) {
  if (options !== undefined) outside('readdirSync with options')
  const names = listing(absolute(path))
  if (names === undefined) outside(`readdirSync of a directory not snapshotted: ${path}`)
  return names
}

export default { readFileSync, existsSync, statSync, readdirSync }
