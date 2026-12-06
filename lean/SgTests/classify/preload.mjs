// Loaded with --import in every Node process of a supergateway test run (NODE_OPTIONS). Records,
// for the test running at the time, each call that makes it impure: a server, socket or HTTP
// request, a timer, a child process, a worker, or the filesystem. `node:test` is swapped for
// test-wrap.mjs, which marks when each test's body runs.
import { register, syncBuiltinESMExports, createRequire } from 'node:module'
const require = createRequire(import.meta.url)
const fs = require('node:fs')
const LOG = process.env.SG_CLASSIFY_LOG
const append = fs.appendFileSync
register(new URL('./hooks.mjs', import.meta.url))

globalThis.__sgCur = null
const seen = new Set()
export function note(kind) {
  const cur = globalThis.__sgCur
  if (!cur || !LOG) return
  const k = cur.id + '\0' + kind
  if (seen.has(k)) return
  seen.add(k)
  append(LOG, JSON.stringify({ file: cur.file, test: cur.name, n: cur.n, kind }) + '\n')
}
globalThis.__sgNote = note

const wrap = (obj, key, kind) => {
  const f = obj?.[key]
  if (typeof f !== 'function' || f.__sg) return
  const g = function (...a) { note(kind); return new.target ? Reflect.construct(f, a, new.target) : f.apply(this, a) }
  Object.defineProperties(g, Object.getOwnPropertyDescriptors(f))
  g.__sg = true
  try { obj[key] = g } catch {}
}

for (const k of ['setTimeout', 'setInterval', 'setImmediate']) wrap(globalThis, k, 'timer')
const timers = require('node:timers')
for (const k of ['setTimeout', 'setInterval', 'setImmediate']) wrap(timers, k, 'timer')
const tp = require('node:timers/promises')
for (const k of ['setTimeout', 'setInterval', 'setImmediate']) wrap(tp, k, 'timer')
if (tp.scheduler) for (const k of ['wait', 'yield']) wrap(tp.scheduler, k, 'timer')

const cp = require('node:child_process')
for (const k of ['spawn', 'spawnSync', 'exec', 'execSync', 'execFile', 'execFileSync', 'fork']) wrap(cp, k, 'child_process')

const net = require('node:net')
wrap(net.Server.prototype, 'listen', 'server')
wrap(net.Socket.prototype, 'connect', 'socket')
for (const m of ['node:http', 'node:https']) {
  const h = require(m)
  wrap(h, 'request', 'http_request')
  wrap(h, 'get', 'http_request')
}
wrap(require('node:dgram'), 'createSocket', 'socket')
wrap(globalThis, 'fetch', 'http_request')
wrap(globalThis, 'WebSocket', 'socket')
wrap(require('node:worker_threads'), 'Worker', 'worker')

const fsp = require('node:fs/promises')
for (const k of Object.keys(fs)) {
  if (typeof fs[k] === 'function' && /^[a-z]/.test(k) && !['Stats', 'Dirent'].includes(k)) wrap(fs, k, 'fs')
}
for (const k of Object.keys(fsp)) if (typeof fsp[k] === 'function') wrap(fsp, k, 'fs')
syncBuiltinESMExports()
