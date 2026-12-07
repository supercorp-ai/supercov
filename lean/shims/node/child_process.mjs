// node:child_process for programs run in Lean: a spawned child is a stand-in program run on the
// event loop, its stdin, stdout and stderr in-memory streams. No real process starts.
//
// A stand-in is chosen by the command line (`programs`, first match wins). The built-in one is
// an MCP stdio server answering initialize, tools/list and tools/call with fixed JSON-RPC; it
// stands in for a command line naming an MCP peer script. A command no stand-in matches is
// outside the model.
import { EventEmitter, unhandledErrors } from './events.mjs'
import { Readable, Writable } from './stream.mjs'
import { io } from './_network.mjs'
import {
  queueMicrotask as tickLater,
  outside,
  spawn as spawnProgram,
  env as hostEnv,
  hold,
  release,
  exitWhenIdle,
  endInstance,
  onCrash,
} from 'lean:prim'
import { Process } from './globals.mjs'
import { files, modes, dirs, removed } from './_fs_state.mjs'
import { existsSync } from './fs.mjs'

let nextPid = 40000

// The process table, as `ps` reports it: the test process and every child the model runs that
// has not exited, by pid, with its parent, process group and command line.
const table = new Map()
table.set(4242, { ppid: 4241, pgid: 4242, command: 'node test', child: null })

function esrch() {
  const error = new Error('kill ESRCH')
  error.code = 'ESRCH'
  error.errno = -3
  error.syscall = 'kill'
  return error
}

// `process.kill(pid, signal)`: a pid's process, or (negative) every process in a group.
export function killPid(pid, signal) {
  const sig = signal === undefined ? 'SIGTERM' : signal
  if (sig !== 0 && SIGNALS[sig] === undefined && !Object.values(SIGNALS).includes(sig)) outside(`kill with signal ${sig}`)
  const targets = []
  for (const [p, entry] of table) if (pid < 0 ? entry.pgid === -pid : p === pid) targets.push(entry)
  if (targets.length === 0) throw esrch()
  if (sig === 0) return true
  for (const entry of targets) {
    if (entry.child === null) outside('a signal to the test process')
    entry.child.kill(sig)
  }
  return true
}

// `ps` over the table: the columns the forms `-eo <cols>` (every process) and
// `-o <cols> -p <pid>` (one) ask for. Exit status 1, nothing written, when no process matches.
function ps(args) {
  let cols
  let only
  for (let i = 0; i < args.length; i++) {
    if (args[i] === '-eo') cols = args[++i]
    else if (args[i] === '-o') cols = args[++i]
    else if (args[i] === '-p') only = Number(args[++i])
    else outside(`ps ${args.join(' ')}`)
  }
  if (cols === undefined) outside(`ps ${args.join(' ')}`)
  const names = cols.split(',').map((c) => c.replace(/=$/, ''))
  const rows = []
  for (const [pid, entry] of table) {
    if (only !== undefined && pid !== only) continue
    rows.push(
      names
        .map((n) => {
          if (n === 'pid') return String(pid).padStart(5)
          if (n === 'ppid') return String(entry.ppid).padStart(5)
          if (n === 'pgid') return String(entry.pgid).padStart(5)
          if (n === 'stat') return 'S'
          // Every process of the table is the test user's: a root-owned process is outside the model
          if (n === 'uid') return '  501'
          if (n === 'command' || n === 'args') return entry.command
          outside(`ps column ${n}`)
        })
        .join(' '),
    )
  }
  return { status: rows.length === 0 ? 1 : 0, stdout: rows.length === 0 ? '' : rows.join('\n') + '\n' }
}

// Signal numbers Node reports in `128 + n` exit codes and accepts in `kill`.
const SIGNALS = { SIGHUP: 1, SIGINT: 2, SIGKILL: 9, SIGTERM: 15 }

// The MCP stdio stand-in: newline-delimited JSON-RPC on stdin, replies on stdout. It exits 0 when
// its stdin ends, and on a signal as a process with no handler for it.
export function mcpStandIn(child) {
  const tools = [
    {
      name: 'echo',
      description: 'Echo the value argument',
      inputSchema: { type: 'object', properties: { value: { type: 'string' } } },
    },
  ]
  const send = (message) => child.stdout.write(JSON.stringify(message) + '\n')
  let buffered = ''
  child.stdin.on('data', (chunk) => {
    buffered += typeof chunk === 'string' ? chunk : chunk.toString('utf8')
    let end
    while ((end = buffered.indexOf('\n')) !== -1) {
      const line = buffered.slice(0, end)
      buffered = buffered.slice(end + 1)
      if (!line.trim()) continue
      let request
      try {
        request = JSON.parse(line)
      } catch {
        send({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'Parse error' } })
        continue
      }
      const { id, method, params = {} } = request
      if (id === undefined || method === undefined) continue
      if (method === 'initialize')
        send({
          jsonrpc: '2.0',
          id,
          result: {
            protocolVersion: params.protocolVersion === undefined ? '2025-06-18' : params.protocolVersion,
            capabilities: { tools: {} },
            serverInfo: { name: 'mcp-stand-in', version: '1.0.0' },
          },
        })
      else if (method === 'ping') send({ jsonrpc: '2.0', id, result: {} })
      else if (method === 'tools/list') send({ jsonrpc: '2.0', id, result: { tools } })
      else if (method === 'tools/call') {
        const args = params.arguments === undefined ? {} : params.arguments
        if (params.name === 'echo')
          send({ jsonrpc: '2.0', id, result: { content: [{ type: 'text', text: String(args.value) }] } })
        else send({ jsonrpc: '2.0', id, error: { code: -32602, message: `Unknown tool: ${params.name}` } })
      } else send({ jsonrpc: '2.0', id, error: { code: -32601, message: 'Method not found' } })
    }
  })
  child.stdin.on('end', () => child.exit(0))
}

const MCP_PEER = /(?:^|[\s/'"])[\w.-]*(?:peer|mcp-server|mcp_server)[\w.-]*\.(?:mjs|cjs|js|ts)\b/

// A Node flag that loads a module before the program (`--require x`, `--import=x`, …): its name.
function preloadFlag(flag) {
  const name = flag.split('=')[0]
  return ['-r', '--require', '--import', '--loader', '--experimental-loader'].includes(name) ? name : undefined
}

// `node [flags] <script> [args]` where the script is a module of the translated program (or, for
// `dist/<name>.js`, its source `src/<name>.ts`): a fresh instance of the program runs it, with the
// child as its process. `undefined`: not such a command.
function nodeScript(file, args, cwd) {
  const base = file.split('/').pop()
  if (base !== 'node' && file !== process.execPath) return undefined
  let i = 0
  while (i < args.length && args[i].startsWith('-')) {
    if (['-e', '--eval'].includes(args[i])) return evalScript(args[i + 1], args.slice(i + 2))
    if (['-p', '--print'].includes(args[i])) return undefined
    const preload = preloadFlag(args[i])
    if (preload !== undefined) outside(`node ${preload}: a preloaded module (the model does not run it)`)
    i += 1
  }
  if (i >= args.length) return undefined
  const script = args[i]
  // the project's programs are named from its root (the test process's directory); a relative
  // script is the child's working directory's
  const root = hostEnv('cwd()')
  const base = cwd === undefined || cwd === null ? process.cwd() : String(cwd).startsWith('/') ? String(cwd) : process.cwd() + '/' + cwd
  const abs = script.startsWith('/') ? script : base + '/' + script
  if (!abs.startsWith(root + '/')) return undefined
  const rel = abs.slice(root.length + 1).replace(/\/\.\//g, '/')
  const candidates = [rel]
  if (rel.startsWith('dist/') && rel.endsWith('.js')) candidates.push('src/' + rel.slice(5, -3) + '.ts')
  const path = candidates.find((p) => spawnProgram(p))
  return path === undefined ? undefined : { path, argv: ['node', abs, ...args.slice(i + 1)] }
}

// The key of a `node -e` script's module (TestRuns/prepare.py's `eval_key`).
function evalKey(code) {
  let h = 0
  for (let i = 0; i < code.length; i++) h = (h * 31 + code.charCodeAt(i)) % 4294967296
  return h
}

// `node -e <code> [args]`: the module the test run made of a literal script (an ES module, where
// Node runs the code as a CommonJS script), with `process.argv` the node binary and the args.
function evalScript(code, args) {
  if (typeof code !== 'string') return undefined
  const path = `__eval__/e${evalKey(code)}.mjs`
  return spawnProgram(path) ? { path, argv: ['node', ...args] } : undefined
}

// A shell line's words: blanks split them, single and double quotes group them; with the
// command's environment `env`, `$NAME` / `${NAME}` inside double quotes expand. `undefined` for
// anything else a shell would interpret (other `$`, backquotes, backslashes, pipes,
// redirections, globs, unbalanced quotes).
function shellWords(line, env) {
  const words = []
  let word = null
  let i = 0
  while (i < line.length) {
    const c = line[i]
    if (c === ' ' || c === '\t' || c === '\n') {
      if (word !== null) words.push(word)
      word = null
      i++
    } else if (c === "'" || c === '"') {
      const end = line.indexOf(c, i + 1)
      if (end === -1) return undefined
      let quoted = line.slice(i + 1, end)
      if (c === '"') {
        // a parameter expansion `$NAME` / `${NAME}` (from the command's environment, unset is
        // empty); any other `$`, a backquote or a backslash is not modelled
        if (env === undefined && /[$`\\]/.test(quoted)) return undefined
        if (/`|\\/.test(quoted)) return undefined
        const expansion = /\$(?:\{([A-Za-z_]\w*)\}|([A-Za-z_]\w*))/g
        if (quoted.replace(expansion, '').includes('$')) return undefined
        const value = (name) => (env !== null && typeof env === 'object' && typeof env[name] === 'string' ? env[name] : '')
        quoted = quoted.replace(expansion, (_, a, b) => value(a ?? b))
      }
      word = (word === null ? '' : word) + quoted
      i = end + 1
    } else if (/[|&;<>()$`\\*?{}~]/.test(c)) {
      return undefined
    } else {
      word = (word === null ? '' : word) + c
      i++
    }
  }
  if (word !== null) words.push(word)
  return words
}

// `sh -c '[exec] node <script> [args]'` (a `shell: true` spawn of a node command): the script's
// instance, as `nodeScript`. A line with anything else a shell would interpret is not such a
// command.
function shellScript(file, args, cwd, env) {
  if (!/(^|\/)(ba|z|da)?sh$/.test(file) || args.length !== 2 || args[0] !== '-c') return undefined
  let words = shellWords(args[1], env)
  if (words === undefined || words.length === 0) return undefined
  if (words[0] === 'exec') words = words.slice(1)
  if (words.length === 0) return undefined
  return nodeScript(words[0], words.slice(1), cwd)
}

// A command named without a slash, found on the child's PATH as a launcher script the run wrote
// (`#!/bin/sh` then `exec "<node>" "<script>" "$@"`, created executable, as npx is a script):
// the script's instance with the launcher's arguments, as `nodeScript`. The lookup stops at a
// directory the run did not make (what it holds is unknown); any other text is not modelled.
function launcherScript(file, args, env, cwd) {
  if (file.includes('/')) return undefined
  const path = env !== null && typeof env === 'object' ? env.PATH : undefined
  if (typeof path !== 'string') return undefined
  for (const dir of path.split(':')) {
    if (dir === '' || dirs[dir] !== true) return undefined
    const p = dir + '/' + file
    if (!(p in files) || p in removed) continue
    if ((modes[p] & 0o111) === 0) return undefined
    const m = /^#!\/bin\/sh\nexec ((?:"[^"$`\\]*" )+)"\$@"\n$/.exec(files[p])
    if (m === null) return undefined
    const words = shellWords(m[1])
    if (words === undefined || words.length === 0) return undefined
    return nodeScript(words[0], [...words.slice(1), ...args], cwd)
  }
  return undefined
}

function programInstance(script) {
  return (side) => {
    side.argv = script.argv
    side.onSignal = (sig) => {
      const proc = side.process
      if (proc.listenerCount(sig) > 0) proc.emit(sig, sig)
      else side.parent._exited(null, sig)
    }
    side.process = new Process(side)
    const inst = spawnProgram(script.path, side.process)
    side.inst = inst
    // an exception nothing caught: the process's 'uncaughtException' listeners, else it dies
    // with exit code 1, its stderr saying why (the lines of Node's report the model knows: not
    // its source line or stack frames)
    onCrash(inst, (error) => {
      const proc = side.process
      if (proc.listenerCount('uncaughtException') > 0) {
        proc.emit('uncaughtException', error, 'uncaughtException')
        return
      }
      if (side.parent._done) return
      if (error instanceof Error) {
        const head = error.message === '' ? error.name : `${error.name}: ${error.message}`
        const event = unhandledErrors.has(error) ? "    throw er; // Unhandled 'error' event\n    ^\n\n" : ''
        side.stderr.write(`${event}${head}\n`)
      }
      side.parent._exited(1, null)
    })
    // a program with nothing left to do exits, as Node's process does when its loop is empty
    exitWhenIdle(inst, () => {
      if (!side.parent._done) side.process.exit()
    })
  }
}

// A write to a pipe whose read end is closed.
function epipe() {
  const error = new Error('write EPIPE')
  error.code = 'EPIPE'
  error.errno = -32
  error.syscall = 'write'
  return error
}

// A child's stdin: while it is read and has not ended, it keeps the child running.
class ChildStdin extends Readable {
  resume() {
    if (this._hold === undefined && !this._endEmitted && !this.destroyed) {
      this._hold = hold()
      const done = () => this._unhold()
      this.once('end', done)
      this.once('close', done)
    }
    return super.resume()
  }
  pause() {
    this._unhold()
    return super.pause()
  }
  _unhold() {
    if (this._hold !== undefined) {
      release(this._hold)
      this._hold = undefined
    }
  }
}

// (test on the command line, program), first match wins.
export const programs = [[(line) => MCP_PEER.test(line), mcpStandIn]]

// One end of a child's stdio pipe as its parent sees it, open while any process holds it: the
// child, and every process it spawned with that stdio inherited (`stdio: 'inherit'`), which
// writes to (or reads from) the same pipe and keeps it open after the child exits.
class Pipe {
  constructor(proc, name) {
    this.proc = proc
    this.name = name
    this.holders = 0
  }
  hold() {
    this.holders++
  }
  drop() {
    this.holders--
    if (this.holders === 0) this.proc._pipeClosed(this.name)
  }
}

// Where a child's stdout or stderr goes: a pipe its parent reads, the test process's own
// output (inherited by a child of the test process), or nowhere ('ignore').
function writeTo(target, chunk) {
  if (target instanceof Pipe) {
    const r = target.proc[target.name]
    if (r !== null && target.holders > 0) io(() => r.push(chunk))
  } else if (target !== null) target.write(chunk)
}

// The stand-in's side of a child: what it reads and writes, and how it ends.
class ChildSide {
  constructor(parent, targets, stdin) {
    this.parent = parent
    this.cwd = parent._cwd
    // [stdin pipe or null, stdout target, stderr target], as children it spawns inherit them
    this.targets = targets
    this.stdin = stdin
    this.stdout = new Writable({
      write: (chunk, _encoding, callback) => {
        writeTo(targets[1], chunk)
        callback()
      },
    })
    this.stderr = new Writable({
      write: (chunk, _encoding, callback) => {
        writeTo(targets[2], chunk)
        callback()
      },
    })
    this.argv = parent.spawnargs
    this.env = parent._env
    this.pid = parent.pid
    this.ppid = parent._ppid
    this.onSignal = null
    this.process = null
    this.inst = undefined
    this.stdinClosed = false
  }
  exit(code) {
    this.parent._exited(code, null)
  }
}

export class ChildProcess extends EventEmitter {
  constructor() {
    super()
    this.pid = undefined
    this.exitCode = null
    this.signalCode = null
    this.killed = false
    this.connected = false
    this.spawnfile = undefined
    this.spawnargs = []
    this.stdin = null
    this.stdout = null
    this.stderr = null
    this.stdio = [null, null, null]
    this._side = null
    this._done = false
  }
  _start(file, args, options) {
    this.spawnfile = file
    this.spawnargs = [file, ...args]
    // no env option: the child inherits a copy of the parent's environment, as Node's spawn does
    this._env = options.env === undefined ? { ...process.env } : options.env
    // the child's working directory: the cwd option (relative to the parent's), else the parent's
    const cwd = options.cwd === undefined || options.cwd === null ? undefined : String(options.cwd)
    this._cwd = cwd === undefined ? process.cwd() : cwd.startsWith('/') ? cwd : process.cwd() + '/' + cwd
    if (cwd !== undefined && !existsSync(this._cwd)) outside(`spawn with a cwd that does not exist: ${cwd}`)
    const line = this.spawnargs.join(' ')
    const script =
      nodeScript(file, args, options.cwd) ?? shellScript(file, args, options.cwd, this._env) ?? launcherScript(file, args, this._env, options.cwd)
    // NODE_OPTIONS reaches every Node program the child runs: a preload in it is outside too
    const nodeOptions = script === undefined ? undefined : this._env.NODE_OPTIONS
    if (typeof nodeOptions === 'string') {
      const preload = nodeOptions.split(/\s+/).map(preloadFlag).find((f) => f !== undefined)
      if (preload !== undefined) outside(`NODE_OPTIONS ${preload}: a preloaded module (the model does not run it)`)
    }
    const entry = script !== undefined ? [null, programInstance(script)] : programs.find(([test]) => test(line))
    if (entry === undefined) outside(`spawn of a command no stand-in models: ${line}`)
    this.pid = nextPid++
    const parentPid = process.pid
    const parentEntry = table.get(parentPid)
    table.set(this.pid, {
      ppid: parentPid,
      pgid: options.detached === true ? this.pid : parentEntry === undefined ? parentPid : parentEntry.pgid,
      command: line,
      child: this,
    })
    // each stdio entry: 'pipe' (also null or undefined), 'ignore', or inherited from the
    // spawner ('inherit', its fd number, or its own stream)
    const own = [process.stdin, process.stdout, process.stderr]
    const mode = (i) => {
      const s = options.stdio
      const m = s === undefined || s === null ? 'pipe' : typeof s === 'string' ? s : s[i]
      if (m === undefined || m === null || m === 'pipe' || m === 'overlapped') return 'pipe'
      if (m === 'ignore') return 'ignore'
      if (m === 'inherit' || m === i || m === own[i]) return 'inherit'
      return outside(`spawn with stdio[${i}] ${typeof m === 'string' ? m : typeof m}`)
    }
    const modes = [mode(0), mode(1), mode(2)]
    // the spawner: a child the model runs (its side), or the test process
    const spawner = process._child
    const names = ['stdin', 'stdout', 'stderr']
    this._ppid = parentPid
    this._pipes = [null, null, null]
    const targets = [null, null, null]
    this._held = []
    for (let i = 0; i < 3; i++) {
      if (modes[i] === 'pipe') {
        const pipe = new Pipe(this, names[i])
        this._pipes[i] = pipe
        targets[i] = pipe
      } else if (modes[i] === 'inherit') {
        targets[i] = spawner === null ? (i === 0 ? null : own[i]) : spawner.targets[i]
      }
      if (targets[i] instanceof Pipe) {
        targets[i].hold()
        this._held.push(targets[i])
      }
    }
    // the child's stdin: its own pipe, the spawner's (the same stream), or one already at its
    // end (/dev/null)
    let stdin
    if (modes[0] === 'inherit') stdin = spawner === null ? process.stdin : spawner.stdin
    else if (modes[0] === 'ignore') {
      // /dev/null: Node reads it as an fs.ReadStream (autoClose false), which ends at once and
      // never emits 'close' (a pipe's socket closes after its end)
      stdin = new ChildStdin({ autoDestroy: false })
      stdin.push(null)
    } else stdin = new ChildStdin()
    const side = new ChildSide(this, targets, stdin)
    this._side = side
    // a live child keeps its parent running
    this._parentHold = hold()
    const stdinPipe = this._pipes[0]
    if (stdinPipe !== null) {
      this.stdin = new Writable({
        write: (chunk, _encoding, callback) => {
          // the child closed the pipe's read end (`fs.closeSync(0)`): the write fails as I/O
          if (side.stdinClosed) {
            io(() => callback(epipe()))
            return
          }
          if (stdinPipe.holders > 0) io(() => side.stdin.push(chunk))
          callback()
        },
        final: (callback) => {
          if (stdinPipe.holders > 0) io(() => side.stdin.push(null))
          callback()
        },
      })
    }
    if (this._pipes[1] !== null) this.stdout = new Readable()
    if (this._pipes[2] !== null) this.stderr = new Readable()
    this.stdio = [this.stdin, this.stdout, this.stderr]
    tickLater(() => this.emit('spawn'))
    io(() => entry[1](side))
  }
  _exited(code, signal) {
    if (this._done) return
    this._done = true
    release(this._parentHold)
    table.delete(this.pid)
    // the process is gone: its servers stop listening
    const proc = this._side === null ? null : this._side.process
    if (proc !== null && proc !== undefined) for (const server of [...proc._servers]) server.close()
    // and its outgoing connections close, as the OS closes a dead process's sockets
    if (proc !== null && proc !== undefined && proc._connections !== undefined) {
      const open = [...proc._connections]
      proc._connections.clear()
      for (const close of open) close()
    }
    io(() => {
      // a program instance's process is gone (once what it wrote is delivered): its timers
      // never fire
      if (this._side !== null && this._side.inst !== undefined) endInstance(this._side.inst)
      this.exitCode = code
      this.signalCode = signal
      // the process is gone, so its ends of the pipes close before anything hears of it: an
      // 'exit' listener may itself exit (and stop its own program where it is). Node destroys a
      // child's stdin when it exits, so a process still reading that pipe (stdin inherited)
      // reads its end; a stdout or stderr still held by one (stdout or stderr inherited) stays
      // open, its readable ending and 'close' firing when the last holder exits. The end and
      // 'close' come after 'exit', as they are delivered later.
      if (this.stdin !== null) {
        this.stdin.destroy()
        if (this._pipes[0].holders > 1) io(() => this._side.stdin.push(null))
      }
      this._exitEmitted = true
      for (const pipe of this._held) pipe.drop()
      this._maybeClose()
      this.emit('exit', code, signal)
    })
  }
  _pipeClosed(name) {
    if (name !== 'stdin' && this[name] !== null) this[name].push(null)
    if (this._exitEmitted) this._maybeClose()
  }
  _maybeClose() {
    if (this._closed) return
    const out = this._pipes[1]
    const err = this._pipes[2]
    if ((out !== null && out.holders > 0) || (err !== null && err.holders > 0)) return
    this._closed = true
    io(() => this.emit('close', this.exitCode, this.signalCode))
  }
  kill(signal) {
    const sig = signal === undefined ? 'SIGTERM' : signal
    if (this._done) return false
    if (sig === 0) return true
    this.killed = true
    const side = this._side
    if (side !== null && side.onSignal !== null && sig !== 'SIGKILL') io(() => side.onSignal(sig))
    else this._exited(null, typeof sig === 'number' ? Object.keys(SIGNALS).find((k) => SIGNALS[k] === sig) : sig)
    return true
  }
  ref() {}
  unref() {}
  disconnect() {}
}

export function spawn(command, args, options) {
  if (!Array.isArray(args)) {
    options = args
    args = []
  }
  const child = new ChildProcess()
  const opts = options === undefined ? {} : options
  if (opts.shell) {
    child._start('/bin/sh', ['-c', [command, ...args].join(' ')], opts)
  } else child._start(command, args, opts)
  return child
}

export function execFile(file) {
  outside(`execFile ${file}`)
}

export function exec(command) {
  outside(`exec ${command}`)
}

export function fork(modulePath) {
  outside(`fork ${modulePath}`)
}

export function spawnSync(command) {
  outside(`spawnSync ${command}`)
}

export function execSync(command) {
  outside(`execSync ${command}`)
}

export function execFileSync(file, args, options) {
  if (file === 'ps' && Array.isArray(args)) {
    const r = ps(args)
    if (r.status !== 0) {
      const error = new Error(`Command failed: ps ${args.join(' ')}`)
      error.status = r.status
      error.signal = null
      error.stdout = r.stdout
      error.stderr = ''
      throw error
    }
    const encoding = options !== undefined && options !== null ? options.encoding : undefined
    return encoding === undefined || encoding === null || encoding === 'buffer' ? Buffer.from(r.stdout) : r.stdout
  }
  outside(`execFileSync ${file}`)
}

export default { ChildProcess, spawn, execFile, exec, fork, spawnSync, execSync, execFileSync }
