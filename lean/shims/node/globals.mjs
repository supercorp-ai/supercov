// The globals of a program run in Lean: `process`, `Date.now`, `performance.now`,
// `structuredClone`. Evaluated before the program's own modules.
import { defineGlobal, now, env, outside, defineAccessor, defineData, defineOwn, hasOwn, ownDescriptor, getPrototypeOf, ordinaryHasInstance, objectCreate, queueMicrotask as primQueueMicrotask } from 'lean:prim'
import { EventEmitter } from './events.mjs'
import { fetch, Headers, Response } from './fetch.mjs'
import * as childProcess from './child_process.mjs'
import { Readable, Writable } from './stream.mjs'
import './console.mjs'
import './abort.mjs'
import './text_decoder.mjs'

// The virtual clock starts at a fixed instant.
const epoch = 1767225600000

// The test process's `process`, or (with `child`) a spawned child's: a fresh instance of the
// program runs with it as its `process`, its output going to the child's pipes.
export class Process extends EventEmitter {
  constructor(child) {
    super()
    this.argv = ['node', 'test']
    this.execArgv = []
    this.execPath = 'node'
    this.env = {}
    this.exitCode = undefined
    this.platform = env('platform')
    this.pid = 4242
    this.ppid = 4241
    this._child = child === undefined ? null : child
    this.versions = { node: '24.0.0' }
    this.version = 'v24.0.0'
    this.arch = 'arm64'
    // The test process's own output is kept, not compared: Node's reporter owns the real one.
    this.output = { stdout: [], stderr: [] }
    const sink = (name) => {
      const w = new Writable({
        write: (chunk, _encoding, callback) => {
          this.output[name].push(typeof chunk === 'string' ? chunk : String(chunk))
          callback()
        },
      })
      w.isTTY = false
      w.fd = name === 'stdout' ? 1 : 2
      return w
    }
    this.stdout = sink('stdout')
    this.stderr = sink('stderr')
    this.stdin = new Readable()
    this.stdin.isTTY = false
    this.stdin.fd = 0
    if (child !== undefined) {
      this.argv = child.argv
      this.execPath = child.argv[0]
      this.env = child.env
      this.pid = child.pid
      this.ppid = 4242
      for (const name of ['stdout', 'stderr']) {
        const w = child[name]
        w.isTTY = false
        w.fd = name === 'stdout' ? 1 : 2
        this[name] = w
      }
      this.stdin = child.stdin
      this.stdin.isTTY = false
      this.stdin.fd = 0
    }
  }
  emitWarning(warning, type) {
    const text = typeof warning === 'string' ? warning : warning.message
    this.stderr.write(`(node:${this.pid}) ${type === undefined ? 'Warning' : type}: ${text}\n`)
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
  kill(pid, signal) {
    return childProcess.killPid(pid, signal)
  }
  exit(code) {
    if (this._child !== null) {
      // A child's exit: the parent sees it; code that runs after it in the same turn still runs
      // in the model (Node stops at once).
      const status = code === undefined ? (this.exitCode === undefined ? 0 : this.exitCode) : code
      this._child.exit(status)
      return
    }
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
  // Iterables (strings, arrays, Map, Set, iterators) by iteration; array-likes by `length`.
  if (typeof source === 'string' || Array.isArray(source) || source instanceof Map || source instanceof Set || source.length === undefined) {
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
  // A fetch `Headers` iterates as its entries.
  if (entries instanceof Headers) entries = entries.entries()
  for (const [k, v] of entries) defineData(out, k, v)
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
// Own data properties, as the model keeps them (enumerable, writable, configurable). A
// descriptor that would make an accessor or a non-enumerable property is outside the model.
const ownKeys = (o) => (o === null || o === undefined ? [] : Object.keys(o))
// An own property, enumerable or not (a heap object's are known to the model; others by their keys).
const isOwn = (o, k) => {
  const own = hasOwn(o, k)
  return own === undefined ? ownKeys(o).includes(String(k)) : own
}
defineGlobal('Object.hasOwn', (o, k) => {
  if (o === null || o === undefined) throw new TypeError('Cannot convert undefined or null to object')
  return isOwn(o, k)
})
defineGlobal('Object.getOwnPropertyDescriptor', (o, k) => {
  const d = ownDescriptor(o, k)
  if (d === undefined) return undefined
  if (d === null) {
    if (!ownKeys(o).includes(String(k))) return undefined
    return { value: o[k], writable: true, enumerable: true, configurable: true }
  }
  if (d.length === 5) return { get: d[0], set: d[1], enumerable: d[2], configurable: d[3] }
  return { value: d[0], writable: d[1], enumerable: d[2], configurable: d[3] }
})
defineGlobal('Object.getPrototypeOf', (o) => getPrototypeOf(o))
defineGlobal('Object.defineProperty', (o, k, desc) => {
  if ((typeof o !== 'object' && typeof o !== 'function') || o === null) throw new TypeError('Object.defineProperty called on non-object')
  if (desc.get !== undefined || desc.set !== undefined) {
    if ('value' in desc || 'writable' in desc) throw new TypeError('Invalid property descriptor. Cannot both specify accessors and a value or writable attribute')
    if (desc.configurable === false) outside('Object.defineProperty of a fixed accessor')
    return defineAccessor(o, k, desc.get, desc.set, desc.enumerable === true)
  }
  return defineOwn(o, k, 'value' in desc, desc.value, desc.writable, desc.enumerable, desc.configurable)
})
// Freezing is recorded, not enforced: a later write to a frozen object succeeds in the model
// (it throws in strict-mode JavaScript). Programs freeze constants they never write.
const frozen = new Set()
defineGlobal('Object.freeze', (o) => {
  if ((typeof o === 'object' && o !== null) || typeof o === 'function') frozen.add(o)
  return o
})
defineGlobal('Object.isFrozen', (o) => (typeof o !== 'object' && typeof o !== 'function') || o === null || frozen.has(o))
defineGlobal('Object.prototype.hasOwnProperty.call', (o, k) => isOwn(o, k))
// Symbols as property keys: a reserved string, the same for the same registered key
// (`Symbol.for`), a new one per `Symbol()` call. Not modelled: `typeof` (it says "string"), and
// their absence from `Object.keys` and JSON.
defineGlobal('Symbol.for', (key) => `@@Symbol.for(${String(key)})`)
// Well-known symbols the model consults: `instanceof` calls a `[Symbol.hasInstance]` method.
defineGlobal('Symbol.hasInstance', '@@Symbol.hasInstance')
defineGlobal('Function.prototype.@@Symbol.hasInstance', function (value) { return ordinaryHasInstance(this, value) })
let symbols = 0
defineGlobal('Symbol', (description) => `@@Symbol(${description === undefined ? '' : String(description)})#${++symbols}`)
// `crypto.randomInt(min, max)`: a fixed sequence through the range (a stride prime to most
// ranges), so a run is deterministic and successive draws differ.
let draws = 0
defineGlobal('crypto.randomInt', (min, max) => {
  if (max === undefined) {
    max = min
    min = 0
  }
  const span = max - min
  draws++
  return min + ((draws * 7919) % span)
})
// `Object.create(proto)`: `null` (a dictionary; the model's plain objects inherit nothing it
// reads as own data, so an empty object), `Object.prototype`, or an object as the prototype.
defineGlobal('Object.create', (proto, properties) => {
  if (properties !== undefined) outside('Object.create with property descriptors')
  return objectCreate(proto)
})
