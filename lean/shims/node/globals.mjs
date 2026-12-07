// The globals of a program run in Lean: `process`, `Date`, `performance.now`,
// `structuredClone`. Evaluated before the program's own modules.
import { defineGlobal, now, env, outside, defineAccessor, defineData, defineOwn, hasOwn, ownDescriptor, getPrototypeOf, ordinaryHasInstance, objectCreate, queueMicrotask as primQueueMicrotask, halt, activeTimers } from 'lean:prim'
import { EventEmitter } from './events.mjs'
import { fetch, Headers, Request, Response } from './fetch.mjs'
import { WebSocket } from './websocket.mjs'
import { ReadableStream, WritableStream, TransformStream, TextDecoderStream } from './web_streams.mjs'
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
    // Node's process functions work called on their own (`exit: process.exit` in a library's
    // platform shim), so these do not depend on `this`.
    const self = this
    this.cwd = () => (self._cwd === undefined ? env('cwd()') : self._cwd)
    this.nextTick = (fn, ...args) => primQueueMicrotask(() => fn(...args))
    this.exit = (code) => exitProcess(self, code)
    // a spawned program's listening servers, closed when it exits
    this._servers = []
    // its open outgoing connections (`ownConnection`), closed when it exits
    this._connections = new Set()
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
      this._cwd = child.cwd
      this.pid = child.pid
      this.ppid = child.ppid === undefined ? 4242 : child.ppid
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
  // The timers and immediates that hold the event loop open. Node also lists its handles and
  // requests (sockets, pipes, file reads), which the model does not name.
  getActiveResourcesInfo() {
    return activeTimers()
  }
  kill(pid, signal) {
    return childProcess.killPid(pid, signal)
  }
}

// `process.exit(code)`
function exitProcess(proc, code) {
  if (proc._child !== null) {
    // A child's exit: the parent sees it, and the program stops here, as Node's process does
    // (no code after it runs, nor anything it scheduled)
    const status = code === undefined ? (proc.exitCode === undefined ? 0 : proc.exitCode) : code
    proc._child.exit(status)
    halt(proc._child.inst)
    return
  }
  const error = new Error('process.exit(' + String(code) + ') in a program run in Lean')
  error.code = 'ERR_PROCESS_EXIT'
  throw error
}

export const process = new Process()
defineGlobal('process', process)
// `Date` in UTC: a time value (ms since the epoch), now from the model's clock. What needs the
// local time zone (components, a date-time without an offset, local getters) is outside.
const MS_DAY = 86400000
const daysFromCivil = (y, m, d) => {
  y -= m <= 2 ? 1 : 0
  const era = Math.floor(y / 400)
  const yoe = y - era * 400
  const doy = Math.floor((153 * (m + (m > 2 ? -3 : 9)) + 2) / 5) + d - 1
  const doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy
  return era * 146097 + doe - 719468
}
const civilFromDays = (z) => {
  z += 719468
  const era = Math.floor(z / 146097)
  const doe = z - era * 146097
  const yoe = Math.floor((doe - Math.floor(doe / 1460) + Math.floor(doe / 36524) - Math.floor(doe / 146096)) / 365)
  const doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100))
  const mp = Math.floor((5 * doy + 2) / 153)
  const d = doy - Math.floor((153 * mp + 2) / 5) + 1
  const m = mp + (mp < 10 ? 3 : -9)
  return [yoe + era * 400 + (m <= 2 ? 1 : 0), m, d]
}
const timeClip = (t) => (!Number.isFinite(t) || Math.abs(t) > 8.64e15 ? NaN : Math.trunc(t) + 0)
const utc = (y, mo, d, h, mi, s, ms) =>
  daysFromCivil(y + Math.floor(mo / 12), (((mo % 12) + 12) % 12) + 1, 1) * MS_DAY + (d - 1) * MS_DAY + ((h * 60 + mi) * 60 + s) * 1000 + ms
const ISO = /^([+-]\d{6}|\d{4})(?:-(\d{2})(?:-(\d{2}))?)?(?:T(\d{2}):(\d{2})(?::(\d{2})(?:\.(\d{1,9}))?)?(Z|[+-]\d{2}:\d{2})?)?$/
// The date time string format (ECMA-262 §21.4.1.32): a date alone is UTC, a date-time without
// an offset is local time.
const parseIso = (text) => {
  const m = ISO.exec(text)
  if (m === null) return NaN
  if (m[4] !== undefined && m[8] === undefined) outside('Date of a date-time without an offset (local time)')
  const year = Number(m[1])
  if (m[1] === '-000000') return NaN
  const month = m[2] === undefined ? 1 : Number(m[2])
  const day = m[3] === undefined ? 1 : Number(m[3])
  const hour = m[4] === undefined ? 0 : Number(m[4])
  const minute = m[5] === undefined ? 0 : Number(m[5])
  const second = m[6] === undefined ? 0 : Number(m[6])
  const ms = m[7] === undefined ? 0 : Number(m[7].slice(0, 3).padEnd(3, '0'))
  if (month < 1 || month > 12 || day < 1 || day > 31 || hour > 24 || minute > 59 || second > 59) return NaN
  if (hour === 24 && (minute !== 0 || second !== 0 || ms !== 0)) return NaN
  // V8 takes any day up to 31 in any month (`2021-02-29` is 1 March).
  let t = utc(year, month - 1, day, hour, minute, second, ms)
  if (m[8] !== undefined && m[8] !== 'Z') {
    const sign = m[8][0] === '-' ? -1 : 1
    const oh = Number(m[8].slice(1, 3)), om = Number(m[8].slice(4, 6))
    if (oh > 23 || om > 59) return NaN
    t -= sign * (oh * 60 + om) * 60000
  }
  return timeClip(t)
}
const pad = (n, w) => String(n).padStart(w, '0')
class DateShim {
  #t
  constructor(...args) {
    if (args.length === 0) this.#t = epoch + now()
    else if (args.length === 1) {
      const v = args[0]
      if (v instanceof DateShim) this.#t = v.getTime()
      else if (typeof v === 'string') this.#t = parseIso(v)
      else if (typeof v === 'number') this.#t = timeClip(v)
      else outside('Date of a value that is not a number, string or Date')
    } else outside('Date from components (local time)')
  }
  getTime() { return this.#t }
  valueOf() { return this.#t }
  #parts() {
    const t = this.#t
    const days = Math.floor(t / MS_DAY)
    const [y, m, d] = civilFromDays(days)
    const ms = t - days * MS_DAY
    return { y, m, d, h: Math.floor(ms / 3600000), mi: Math.floor(ms / 60000) % 60, s: Math.floor(ms / 1000) % 60, ms: ms % 1000, wd: (((days + 4) % 7) + 7) % 7 }
  }
  getUTCFullYear() { return Number.isNaN(this.#t) ? NaN : this.#parts().y }
  getUTCMonth() { return Number.isNaN(this.#t) ? NaN : this.#parts().m - 1 }
  getUTCDate() { return Number.isNaN(this.#t) ? NaN : this.#parts().d }
  getUTCDay() { return Number.isNaN(this.#t) ? NaN : this.#parts().wd }
  getUTCHours() { return Number.isNaN(this.#t) ? NaN : this.#parts().h }
  getUTCMinutes() { return Number.isNaN(this.#t) ? NaN : this.#parts().mi }
  getUTCSeconds() { return Number.isNaN(this.#t) ? NaN : this.#parts().s }
  getUTCMilliseconds() { return Number.isNaN(this.#t) ? NaN : this.#parts().ms }
  toISOString() {
    if (Number.isNaN(this.#t)) throw new RangeError('Invalid time value')
    const p = this.#parts()
    const year = p.y >= 0 && p.y <= 9999 ? pad(p.y, 4) : (p.y < 0 ? '-' : '+') + pad(Math.abs(p.y), 6)
    return `${year}-${pad(p.m, 2)}-${pad(p.d, 2)}T${pad(p.h, 2)}:${pad(p.mi, 2)}:${pad(p.s, 2)}.${pad(p.ms, 3)}Z`
  }
  toJSON() { return Number.isNaN(this.#t) ? null : this.toISOString() }
  static now() { return epoch + now() }
  static parse(text) { return parseIso(String(text)) }
  static UTC(y, mo = 0, d = 1, h = 0, mi = 0, s = 0, ms = 0) {
    const args = [y, mo, d, h, mi, s, ms].map(Number)
    if (args.some((x) => !Number.isFinite(x))) return NaN
    const [yy, ...rest] = args.map(Math.trunc)
    return timeClip(utc(yy >= 0 && yy <= 99 ? 1900 + yy : yy, ...rest))
  }
}
defineGlobal('Date', DateShim)
defineGlobal('performance', { now: () => now(), timeOrigin: epoch })
// `Math.random`: a fixed sequence (a 32-bit xorshift from a constant seed), so a run is
// deterministic; a test passes in Node whatever values it draws.
let randomState = 0x9e3779b9
defineGlobal('Math.random', () => {
  let x = randomState
  x ^= x << 13
  x ^= x >>> 17
  x ^= x << 5
  randomState = x >>> 0
  return randomState / 4294967296
})
defineGlobal('structuredClone', (value) => (value === undefined ? undefined : JSON.parse(JSON.stringify(value))))
// `btoa` / `atob`: base64 of a string's code units (each a byte, 0-255) and back. Input Node
// rejects with a DOMException (a unit past 255; base64 that is not well formed) is outside.
const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'
defineGlobal('btoa', (...args) => {
  if (args.length === 0) throw new TypeError('The "data" argument must be specified')
  const s = String(args[0])
  let out = ''
  for (let i = 0; i < s.length; i += 3) {
    const a = s.charCodeAt(i)
    const b = i + 1 < s.length ? s.charCodeAt(i + 1) : 0
    const c = i + 2 < s.length ? s.charCodeAt(i + 2) : 0
    if (a > 255 || b > 255 || c > 255) outside('btoa of a character past 255 (a DOMException)')
    const n = (a << 16) | (b << 8) | c
    out += B64[n >> 18] + B64[(n >> 12) & 63]
    out += i + 1 < s.length ? B64[(n >> 6) & 63] : '='
    out += i + 2 < s.length ? B64[n & 63] : '='
  }
  return out
})
defineGlobal('atob', (...args) => {
  if (args.length === 0) throw new TypeError('The "data" argument must be specified')
  let s = String(args[0]).replace(/[\t\n\f\r ]/g, '')
  if (s.length % 4 === 0) s = s.replace(/==?$/, '')
  if (s.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(s)) outside('atob of input that is not base64 (a DOMException)')
  let out = ''
  let bits = 0
  let n = 0
  for (const ch of s) {
    n = (n << 6) | B64.indexOf(ch)
    bits += 6
    if (bits >= 8) {
      bits -= 8
      out += String.fromCharCode((n >> bits) & 255)
    }
  }
  return out
})
defineGlobal('Object.is', (a, b) => (a === b ? a !== 0 || 1 / a === 1 / b : a !== a && b !== b))
defineGlobal('fetch', fetch)
defineGlobal('Headers', Headers)
defineGlobal('Response', Response)
defineGlobal('Request', Request)
defineGlobal('WebSocket', WebSocket)
defineGlobal('ReadableStream', ReadableStream)
defineGlobal('WritableStream', WritableStream)
defineGlobal('TransformStream', TransformStream)
defineGlobal('TextDecoderStream', TextDecoderStream)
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
const isObject = (x) => (typeof x === 'object' && x !== null) || typeof x === 'function'
const defineFrom = (o, k, desc) => {
  if (!isObject(desc)) throw new TypeError(`Property description must be an object: ${String(desc)}`)
  if (desc.get !== undefined || desc.set !== undefined) {
    if ('value' in desc || 'writable' in desc) throw new TypeError('Invalid property descriptor. Cannot both specify accessors and a value or writable attribute')
    if (desc.configurable === false) outside('Object.defineProperty of a fixed accessor')
    return defineAccessor(o, k, desc.get, desc.set, desc.enumerable === true)
  }
  return defineOwn(o, k, 'value' in desc, desc.value, desc.writable, desc.enumerable, desc.configurable)
}
defineGlobal('Object.defineProperty', (o, k, desc) => {
  if (!isObject(o)) throw new TypeError('Object.defineProperty called on non-object')
  return defineFrom(o, k, desc)
})
// Each own enumerable property of `props` describes one property of `o`; every description is
// read before any is defined (ObjectDefineProperties).
const defineAll = (o, props) => {
  if (props === null || props === undefined) throw new TypeError('Cannot convert undefined or null to object')
  const descs = Object.keys(props).map((k) => [k, props[k]])
  for (const [k, desc] of descs) {
    if (!isObject(desc)) throw new TypeError(`Property description must be an object: ${String(desc)}`)
  }
  for (const [k, desc] of descs) defineFrom(o, k, desc)
  return o
}
defineGlobal('Object.defineProperties', (o, props) => {
  if (!isObject(o)) throw new TypeError('Object.defineProperties called on non-object')
  return defineAll(o, props)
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
// `for await` steps an object's `[Symbol.asyncIterator]()` (streams are async iterables).
defineGlobal('Symbol.asyncIterator', '@@Symbol.asyncIterator')
// for-of, spread and destructuring call an object's `[Symbol.iterator]()`.
defineGlobal('Symbol.iterator', '@@Symbol.iterator')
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
// `Object.create(proto, props)`: `null` (a dictionary; the model's plain objects inherit nothing
// it reads as own data, so an empty object), `Object.prototype`, or an object as the prototype;
// `props` described as for Object.defineProperties.
defineGlobal('Object.create', (proto, properties) => {
  const o = objectCreate(proto)
  return properties === undefined ? o : defineAll(o, properties)
})
