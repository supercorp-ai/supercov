// The globals of a program run in Lean: `process`, `Date.now`, `performance.now`,
// `structuredClone`. Evaluated before the program's own modules.
import { defineGlobal, now, env, queueMicrotask as primQueueMicrotask } from 'lean:prim'
import { EventEmitter } from './events.mjs'
import { fetch, Headers, Response } from './fetch.mjs'

// The virtual clock starts at a fixed instant.
const epoch = 1767225600000

class Process extends EventEmitter {
  constructor() {
    super()
    this.argv = ['node', 'test']
    this.execArgv = []
    this.execPath = 'node'
    this.env = {}
    this.exitCode = undefined
    this.platform = env('platform')
    this.pid = 4242
    this.ppid = 4241
    this.versions = { node: '24.0.0' }
    this.version = 'v24.0.0'
    this.arch = 'arm64'
  }
  cwd() {
    return env('cwd()')
  }
  nextTick(fn, ...args) {
    primQueueMicrotask(() => fn(...args))
  }
  hrtime(previous) {
    const ms = now()
    const s = Math.floor(ms / 1000)
    const ns = (ms % 1000) * 1000000
    if (previous === undefined) return [s, ns]
    return [s - previous[0], ns - previous[1]]
  }
  uptime() {
    return now() / 1000
  }
  memoryUsage() {
    return { rss: 50000000, heapTotal: 20000000, heapUsed: 10000000, external: 1000000, arrayBuffers: 100000 }
  }
  kill() {
    const error = new Error('kill EPERM')
    error.code = 'EPERM'
    throw error
  }
  exit(code) {
    const error = new Error('process.exit(' + String(code) + ') in a program run in Lean')
    error.code = 'ERR_PROCESS_EXIT'
    throw error
  }
}

export const process = new Process()
defineGlobal('process', process)
defineGlobal('Date.now', () => epoch + now())
defineGlobal('performance', { now: () => now(), timeOrigin: epoch })
defineGlobal('structuredClone', (value) => (value === undefined ? undefined : JSON.parse(JSON.stringify(value))))
defineGlobal('Object.is', (a, b) => (a === b ? a !== 0 || 1 / a === 1 / b : a !== a && b !== b))
defineGlobal('fetch', fetch)
defineGlobal('Headers', Headers)
defineGlobal('Response', Response)
defineGlobal('Array.from', (source, map) => {
  if (source === null || source === undefined) throw new TypeError('Array.from requires an array-like object')
  const out = []
  if (typeof source === 'string' || Array.isArray(source) || source instanceof Map || source instanceof Set) {
    let i = 0
    for (const x of source) {
      out.push(map === undefined ? x : map(x, i))
      i++
    }
    return out
  }
  const n = typeof source.length === 'number' ? source.length : 0
  for (let i = 0; i < n; i++) out.push(map === undefined ? source[i] : map(source[i], i))
  return out
})
defineGlobal('Object.fromEntries', (entries) => {
  const out = {}
  for (const [k, v] of entries) out[k] = v
  return out
})
