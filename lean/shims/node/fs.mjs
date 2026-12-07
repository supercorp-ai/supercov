// node:fs for programs run in Lean: reads of files the harness snapshotted before the run (the
// project's package.json, the root's listing), over an in-memory layer the run writes to
// (temporary directories, config files a test hands a gateway). Writes never reach the disk; the
// layer is shared by every instance of the program, as the disk is. Any other call is outside
// the model.
import { readFile as snapshot, outside } from 'lean:prim'
import { files, modes, dirs, removed } from './_fs_state.mjs'

function absolute(path) {
  const p = typeof path === 'string' ? path : path instanceof URL ? path.pathname : String(path)
  if (p.startsWith('file://')) return new URL(p).pathname
  const a = p.startsWith('/') ? p : process.cwd() + '/' + p
  return normal(a)
}

function normal(a) {
  const out = []
  for (const part of a.split('/')) {
    if (part === '' || part === '.') continue
    if (part === '..') out.pop()
    else out.push(part)
  }
  return '/' + out.join('/')
}


function parent(p) {
  const i = p.lastIndexOf('/')
  return i <= 0 ? '/' : p.slice(0, i)
}

function fsError(code, syscall, path, message) {
  const e = new Error(`${code}: ${message}, ${syscall} '${path}'`)
  e.code = code
  e.syscall = syscall
  e.path = path
  e.errno = code === 'ENOENT' ? -2 : code === 'EEXIST' ? -17 : code === 'ENOTDIR' ? -20 : -21
  return e
}

function hidden(p) {
  for (let q = p; ; q = parent(q)) {
    if (removed[q] === true) return true
    if (q === '/') return false
  }
}

function fileText(p) {
  if (p in files) return files[p]
  if (hidden(p)) return undefined
  return snapshot(p)
}

// A directory the harness listed before the run: its entry names, else undefined.
function listing(p) {
  if (hidden(p)) return undefined
  const text = snapshot('/__lean/dir:' + p)
  return text === undefined ? undefined : JSON.parse(text)
}

// The machine's temporary directory (where tests make their own directories): known to exist,
// its other entries unknown.
let tmp
function tmpRoot() {
  if (tmp === undefined) {
    const text = snapshot('/__lean/os.json')
    tmp = text === undefined ? null : normal(JSON.parse(text).tmpdir)
  }
  return tmp
}

function isDir(p) {
  return dirs[p] === true || listing(p) !== undefined || (p === tmpRoot() && !hidden(p))
}

// Whether the layer knows nothing of a directory: neither made, nor listed, nor holding a
// written file. Such a directory may still exist on the machine (outside the model).
function unknownDir(p) {
  return !isDir(p) && !Object.keys(files).some((f) => f.startsWith(p + '/'))
}

function textOf(data, options) {
  if (typeof data === 'string') return data
  if (data instanceof Uint8Array) return Buffer.from(data).toString(typeof options === 'string' ? options : 'utf8')
  outside('writing data that is not a string or bytes')
}

export function readFileSync(path, options) {
  const p = absolute(path)
  const text = fileText(p)
  if (text === undefined) {
    if (dirs[p] === true || p in removed || (dirs[parent(p)] === true && !(p in files)) || unlisted(p)) throw fsError('ENOENT', 'open', String(path), 'no such file or directory')
    outside(`readFileSync of a file not snapshotted: ${path}`)
  }
  const encoding = typeof options === 'string' ? options : options !== undefined && options !== null ? options.encoding : undefined
  return encoding === undefined || encoding === null ? Buffer.from(text) : text
}

export function writeFileSync(path, data, options) {
  const p = absolute(path)
  if (!isDir(parent(p))) {
    if (unknownDir(parent(p)) && !hidden(parent(p))) outside(`writeFileSync into a directory not snapshotted: ${path}`)
    throw fsError('ENOENT', 'open', String(path), 'no such file or directory')
  }
  if (isDir(p)) throw fsError('EISDIR', 'open', String(path), 'illegal operation on a directory')
  // a file keeps the mode it was created with (`{ mode: 0o755 }`; the umask is not modelled)
  if (!(p in files)) modes[p] = options !== null && typeof options === 'object' && typeof options.mode === 'number' ? options.mode : 0o666
  files[p] = textOf(data, options)
  delete removed[p]
}

export function appendFileSync(path, data, options) {
  const p = absolute(path)
  const before = p in files ? files[p] : fileText(p)
  writeFileSync(path, (before === undefined ? '' : before) + textOf(data, options), options)
}

// A path the harness's listing of its directory does not name (the run made no file there).
function unlisted(p) {
  if (p in files || dirs[p] === true) return false
  // a path files.py found absent (a name a test joins to the temporary directory)
  if (snapshot('/__lean/absent:' + p) !== undefined) return true
  const names = listing(parent(p))
  return names !== undefined && !names.includes(p.slice(p.lastIndexOf('/') + 1))
}

export function existsSync(path) {
  const p = absolute(path)
  if (p in files || dirs[p] === true) return true
  if (hidden(p)) return false
  if (snapshot(p) !== undefined || listing(p) !== undefined) return true
  if (dirs[parent(p)] === true || unlisted(p)) return false
  outside(`existsSync of a file not snapshotted: ${path}`)
}

let made = 0
export function mkdtempSync(prefix) {
  const base = absolute(prefix)
  if (!isDir(parent(base))) outside(`mkdtempSync under a directory not snapshotted: ${prefix}`)
  made += 1
  const p = base + String(made).padStart(6, '0')
  dirs[p] = true
  delete removed[p]
  return typeof prefix === 'string' && !prefix.startsWith('/') ? prefix + String(made).padStart(6, '0') : p
}

export function mkdirSync(path, options) {
  const p = absolute(path)
  const recursive = options !== undefined && options !== null && typeof options === 'object' && options.recursive === true
  if (isDir(p)) {
    if (recursive) return undefined
    throw fsError('EEXIST', 'mkdir', String(path), 'file already exists')
  }
  if (p in files) throw fsError('EEXIST', 'mkdir', String(path), 'file already exists')
  if (!isDir(parent(p))) {
    if (!recursive) {
      if (unknownDir(parent(p)) && !hidden(parent(p))) outside(`mkdirSync in a directory not snapshotted: ${path}`)
      throw fsError('ENOENT', 'mkdir', String(path), 'no such file or directory')
    }
    mkdirSync(parent(p), options)
  }
  dirs[p] = true
  delete removed[p]
  return recursive ? p : undefined
}

export function rmSync(path, options) {
  const p = absolute(path)
  const o = options !== undefined && options !== null ? options : {}
  const isFile = fileText(p) !== undefined
  if (!isFile && !isDir(p)) {
    if (o.force === true) return
    if (unknownDir(parent(p)) && !hidden(parent(p))) outside(`rmSync of a path not snapshotted: ${path}`)
    throw fsError('ENOENT', 'rm', String(path), 'no such file or directory')
  }
  if (!isFile && o.recursive !== true) throw fsError('ERR_FS_EISDIR', 'rm', String(path), 'Path is a directory')
  for (const f of Object.keys(files)) if (f === p || f.startsWith(p + '/')) delete files[f]
  for (const d of Object.keys(dirs)) if (d === p || d.startsWith(p + '/')) delete dirs[d]
  removed[p] = true
}

export function unlinkSync(path) {
  const p = absolute(path)
  if (fileText(p) === undefined) {
    if (isDir(p)) throw fsError('EISDIR', 'unlink', String(path), 'illegal operation on a directory')
    throw fsError('ENOENT', 'unlink', String(path), 'no such file or directory')
  }
  rmSync(path)
}

export function realpathSync(path) {
  const p = absolute(path)
  if (isDir(p) || fileText(p) !== undefined) return p
  outside(`realpathSync of a path not snapshotted: ${path}`)
}

class Stats {
  constructor(dir, size) {
    this.dir = dir
    this.size = size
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
  if (isDir(p)) return new Stats(true, 0)
  const text = fileText(p)
  if (text !== undefined) return new Stats(false, Buffer.from(text).length)
  if (hidden(p) || dirs[parent(p)] === true || unlisted(p)) throw fsError('ENOENT', 'stat', String(path), 'no such file or directory')
  outside(`statSync of a path not snapshotted: ${path}`)
}

export function readdirSync(path, options) {
  if (options !== undefined) outside('readdirSync with options')
  const p = absolute(path)
  const listed = listing(p)
  if (listed === undefined && dirs[p] !== true) outside(`readdirSync of a directory not snapshotted: ${path}`)
  const names = (listed === undefined ? [] : listed).filter((n) => !hidden(p + '/' + n))
  for (const q of Object.keys(files).concat(Object.keys(dirs))) {
    if (parent(q) === p) {
      const n = q.slice(p.length === 1 ? 1 : p.length + 1)
      if (!names.includes(n)) names.push(n)
    }
  }
  return names.sort()
}

// Closing a descriptor: only a spawned program's fd 0 once its stdin stream is destroyed (which
// alone leaves the fd open, as on Node): the pipe's read end closes, and what its parent writes
// to the pipe after fails with EPIPE.
export function closeSync(fd) {
  const side = process._child
  if (fd !== 0 || side === null || !process.stdin.destroyed) outside(`closeSync of descriptor ${fd}`)
  side.stdinClosed = true
}

export default {
  readFileSync,
  closeSync,
  writeFileSync,
  appendFileSync,
  existsSync,
  mkdtempSync,
  mkdirSync,
  rmSync,
  unlinkSync,
  realpathSync,
  statSync,
  readdirSync,
}
