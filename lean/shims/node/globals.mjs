// The globals of a program run in Lean: `process`, `Date.now`, `performance.now`,
// `structuredClone`. Evaluated before the program's own modules.
import { defineGlobal, now, env, queueMicrotask as primQueueMicrotask } from 'lean:prim'
import { EventEmitter } from './events.mjs'
import { fetch, Headers, Response } from './fetch.mjs'
import * as childProcess from './child_process.mjs'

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
defineGlobal('Object.assign', (target, ...sources) => {
  if (target === null || target === undefined) throw new TypeError('Cannot convert undefined or null to object')
  for (const source of sources) {
    if (source === null || source === undefined) continue
    for (const k of Object.keys(source)) target[k] = source[k]
  }
  return target
})
// Weak collections: nothing in a run observes collection, so a Map or Set behaves the same.
class WeakMap {
  constructor(entries) {
    this._map = new Map()
    if (entries !== undefined && entries !== null) for (const [k, v] of entries) this.set(k, v)
  }
  get(k) {
    return this._map.get(k)
  }
  set(k, v) {
    if ((typeof k !== 'object' && typeof k !== 'function') || k === null) throw new TypeError('Invalid value used as weak map key')
    this._map.set(k, v)
    return this
  }
  has(k) {
    return this._map.has(k)
  }
  delete(k) {
    return this._map.delete(k)
  }
}
class WeakSet {
  constructor(values) {
    this._set = new Set()
    if (values !== undefined && values !== null) for (const v of values) this.add(v)
  }
  add(v) {
    if ((typeof v !== 'object' && typeof v !== 'function') || v === null) throw new TypeError('Invalid value used in weak set')
    this._set.add(v)
    return this
  }
  has(v) {
    return this._set.has(v)
  }
  delete(v) {
    return this._set.delete(v)
  }
}
defineGlobal('WeakMap', WeakMap)
defineGlobal('WeakSet', WeakSet)
// A test that mocks a built-in leaves it unlinked; reads of it the mock does not answer reach
// the shim (`mockedExt?`).
defineGlobal('real:child_process', childProcess)
// `crypto.randomUUID`: version-4 UUIDs from a counter, so a run is deterministic.
let uuids = 0
defineGlobal('crypto.randomUUID', () => {
  uuids++
  const hex = uuids.toString(16).padStart(12, '0')
  return `00000000-0000-4000-8000-${hex}`
})
