// node:child_process for programs run in Lean: a spawned child is a stand-in program run on the
// event loop, its stdin, stdout and stderr in-memory streams. No real process starts.
//
// A stand-in is chosen by the command line (`programs`, first match wins). The built-in one is
// an MCP stdio server answering initialize, tools/list and tools/call with fixed JSON-RPC; it
// stands in for a command line naming an MCP peer script. A command no stand-in matches is
// outside the model.
import { EventEmitter } from './events.mjs'
import { Readable, Writable } from './stream.mjs'
import { io } from './_network.mjs'
import { queueMicrotask as tickLater, outside, spawn as spawnProgram } from 'lean:prim'
import { Process } from './globals.mjs'

let nextPid = 40000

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

// `node [flags] <script> [args]` where the script is a module of the translated program (or, for
// `dist/<name>.js`, its source `src/<name>.ts`): a fresh instance of the program runs it, with the
// child as its process. `undefined`: not such a command.
function nodeScript(file, args, cwd) {
  const base = file.split('/').pop()
  if (base !== 'node' && file !== process.execPath) return undefined
  let i = 0
  while (i < args.length && args[i].startsWith('-')) {
    if (['-e', '--eval', '-p', '--print'].includes(args[i])) return undefined
    i += ['-r', '--require', '--import', '--loader'].includes(args[i]) ? 2 : 1
  }
  if (i >= args.length) return undefined
  const script = args[i]
  const root = process.cwd()
  const abs = script.startsWith('/') ? script : (cwd === undefined ? root : cwd) + '/' + script
  if (!abs.startsWith(root + '/')) return undefined
  const rel = abs.slice(root.length + 1).replace(/\/\.\//g, '/')
  const candidates = [rel]
  if (rel.startsWith('dist/') && rel.endsWith('.js')) candidates.push('src/' + rel.slice(5, -3) + '.ts')
  const path = candidates.find((p) => spawnProgram(p))
  return path === undefined ? undefined : { path, argv: ['node', abs, ...args.slice(i + 1)] }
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
    spawnProgram(script.path, side.process)
  }
}

// (test on the command line, program), first match wins.
export const programs = [[(line) => MCP_PEER.test(line), mcpStandIn]]

// The stand-in's side of a child: what it reads and writes, and how it ends.
class ChildSide {
  constructor(parent) {
    this.parent = parent
    this.stdin = new Readable()
    this.stdout = new Writable({
      write: (chunk, _encoding, callback) => {
        const out = parent.stdout
        if (out !== null) io(() => out.push(chunk))
        callback()
      },
    })
    this.stderr = new Writable({
      write: (chunk, _encoding, callback) => {
        const err = parent.stderr
        if (err !== null) io(() => err.push(chunk))
        callback()
      },
    })
    this.argv = parent.spawnargs
    this.env = parent._env
    this.pid = parent.pid
    this.onSignal = null
    this.process = null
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
    this._env = options.env === undefined ? {} : options.env
    const line = this.spawnargs.join(' ')
    const script = nodeScript(file, args, options.cwd)
    const entry = script !== undefined ? [null, programInstance(script)] : programs.find(([test]) => test(line))
    if (entry === undefined) outside(`spawn of a command no stand-in models: ${line}`)
    this.pid = nextPid++
    const piped = (i) => {
      const s = options.stdio
      const mode = s === undefined ? 'pipe' : typeof s === 'string' ? s : s[i]
      return mode === undefined || mode === 'pipe' || mode === 'overlapped'
    }
    const side = new ChildSide(this)
    this._side = side
    if (piped(0)) {
      this.stdin = new Writable({
        write: (chunk, _encoding, callback) => {
          if (!this._done) io(() => side.stdin.push(chunk))
          callback()
        },
        final: (callback) => {
          if (!this._done) io(() => side.stdin.push(null))
          callback()
        },
      })
    }
    if (piped(1)) this.stdout = new Readable()
    if (piped(2)) this.stderr = new Readable()
    this.stdio = [this.stdin, this.stdout, this.stderr]
    tickLater(() => this.emit('spawn'))
    io(() => entry[1](side))
  }
  _exited(code, signal) {
    if (this._done) return
    this._done = true
    io(() => {
      this.exitCode = code
      this.signalCode = signal
      this.emit('exit', code, signal)
      const out = this.stdout
      const err = this.stderr
      if (out !== null) out.push(null)
      if (err !== null) err.push(null)
      io(() => this.emit('close', code, signal))
    })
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

export function execFileSync(file) {
  outside(`execFileSync ${file}`)
}

export default { ChildProcess, spawn, execFile, exec, fork, spawnSync, execSync, execFileSync }
