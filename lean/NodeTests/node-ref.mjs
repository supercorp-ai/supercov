// Runs differential cases in Node and encodes results the way NodeDiff.lean does.
import net from 'node:net'
import crypto from 'node:crypto'
import { createRequire } from 'node:module'
const require = createRequire(import.meta.url)

const f64 = new DataView(new ArrayBuffer(8))
const numEnc = (x) => {
  if (Number.isNaN(x)) return '{"f":"nan"}'
  f64.setFloat64(0, x)
  return '{"f":"' + f64.getBigUint64(0).toString(16).padStart(16, '0') + '"}'
}
const q = (s) => JSON.stringify(s)
const hex = (b) => Buffer.from(b.buffer, b.byteOffset, b.byteLength).toString('hex')

export function enc(v) {
  if (v === undefined) return '"$U"'
  if (v === null) return 'null'
  if (typeof v === 'boolean') return String(v)
  if (typeof v === 'number') return numEnc(v)
  if (typeof v === 'string') return q(v)
  if (v instanceof Error) return '{"throw":' + q(v.name) + ',"code":' + (v.code === undefined ? 'null' : q(v.code)) + '}'
  if (Buffer.isBuffer(v)) return '{"buf":"' + hex(v) + '"}'
  if (v instanceof Uint8Array) return '{"u8":"' + hex(v) + '"}'
  if (v instanceof URL) return '{"url":' + q(v.href) + '}'
  if (v instanceof URLSearchParams) return '{"usp":' + q(v.toString()) + '}'
  if (v instanceof crypto.Hash) return '{"hash":1}'
  if (v instanceof net.BlockList) return '{"bl":1}'
  if (v instanceof TextEncoder) return '{"te":1}'
  if (v instanceof TextDecoder) return '{"td":1}'
  if (Array.isArray(v)) return '[' + v.map(enc).join(',') + ']'
  // iterators (URLSearchParams keys/values/entries) are arrays in the model
  if (typeof v.next === 'function' && typeof v[Symbol.iterator] === 'function') return enc([...v])
  return '{"o":{' + Object.keys(v).map((k) => q(k) + ':' + enc(v[k])).join(',') + '}}'
}

function ofJ(slots, j) {
  if (j === null || typeof j !== 'object') return j
  if (Array.isArray(j)) return j.map((x) => ofJ(slots, x))
  if ('$s' in j) return String.fromCharCode(...j.$s)
  if ('$slot' in j) return slots[j.$slot]
  if ('$u' in j) return undefined
  if ('$f' in j) { f64.setBigUint64(0, BigInt('0x' + j.$f)); return f64.getFloat64(0) }
  if ('$o' in j) { const o = {}; for (const [k, v] of (Array.isArray(j.$o) ? j.$o : Object.entries(j.$o))) Object.defineProperty(o, k, { value: ofJ(slots, v), enumerable: true, writable: true, configurable: true }); return o }
  throw new Error('argument form')
}

function resolve(name) {
  let isNew = false
  if (name.startsWith('new:')) { isNew = true; name = name.slice(4) }
  let root, path
  if (name.startsWith('global:')) { root = globalThis; path = name.slice(7) }
  else { const [m, p] = name.split('#'); root = require(m); path = p.replace(/^(default|\*)\./, '') }
  const parts = path.split('.')
  let thisV = root, f = root
  for (const p of parts) { thisV = f; f = f[p] }
  return { f, thisV: parts.length > 1 ? thisV : undefined, isNew }
}

const caught = (fn) => { try { return fn() } catch (e) { return e } }

export function runCase(c) {
  const slots = [], outs = []
  for (const st of c.steps) {
    const args = Array.isArray(st[st.length - 1]) ? ofJ(slots, st[st.length - 1]) : []
    let v
    if (st[0] === 'call') {
      const { f, thisV, isNew } = resolve(st[1])
      v = caught(() => isNew ? new f(...args) : f.apply(thisV, args))
    } else if (st[0] === 'method') {
      const r = slots[st[1]]
      v = caught(() => r[st[2]](...args))
    } else if (st[0] === 'value') {
      v = resolve(st[1]).f
    } else if (st[0] === 'get') {
      v = caught(() => slots[st[1]][st[2]])
    }
    slots.push(v)
    outs.push(enc(v))
  }
  return '[' + outs.join(',') + ']'
}
