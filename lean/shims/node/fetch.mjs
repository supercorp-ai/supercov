// fetch, Headers and Response for programs run in Lean, over the in-memory network (node:http's
// servers). Bodies stream: `res.body.getReader()` sees each chunk as the server writes it.
import { deliver, STATUS_CODES } from './http.mjs'
import { EventEmitter } from './events.mjs'

export class Headers {
  constructor(init) {
    this._map = new Map()
    if (init === undefined || init === null) return
    if (init instanceof Headers) {
      for (const [k, v] of init._map) this._map.set(k, v)
    } else if (Array.isArray(init)) {
      for (const [k, v] of init) this.append(k, v)
    } else {
      for (const k of Object.keys(init)) {
        const v = init[k]
        if (Array.isArray(v)) for (const x of v) this.append(k, x)
        else if (v !== undefined) this.append(k, v)
      }
    }
  }
  append(name, value) {
    const k = String(name).toLowerCase()
    const old = this._map.get(k)
    this._map.set(k, old === undefined ? String(value) : old + ', ' + String(value))
  }
  set(name, value) {
    this._map.set(String(name).toLowerCase(), String(value))
  }
  get(name) {
    const v = this._map.get(String(name).toLowerCase())
    return v === undefined ? null : v
  }
  has(name) {
    return this._map.has(String(name).toLowerCase())
  }
  delete(name) {
    this._map.delete(String(name).toLowerCase())
  }
  forEach(fn) {
    for (const [k, v] of this.entries()) fn(v, k, this)
  }
  entries() {
    return Array.from(this._map.entries()).sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0))
  }
  keys() {
    return this.entries().map((e) => e[0])
  }
  values() {
    return this.entries().map((e) => e[1])
  }
  getSetCookie() {
    const v = this._map.get('set-cookie')
    return v === undefined ? [] : [v]
  }
}

// The body of a response: chunks as they arrive, read through a reader or whole.
class BodyStream {
  constructor() {
    this.chunks = []
    this.ended = false
    this.error = null
    this.waiters = []
    this.locked = false
    this.used = false
  }
  _push(chunk) {
    this.chunks.push(chunk)
    this._wake()
  }
  _end() {
    this.ended = true
    this._wake()
  }
  _fail(error) {
    this.error = error
    this._wake()
  }
  _wake() {
    const waiters = this.waiters
    this.waiters = []
    for (const w of waiters) w()
  }
  _next() {
    return new Promise((resolve, reject) => {
      const attempt = () => {
        if (this.chunks.length > 0) resolve({ value: this.chunks.shift(), done: false })
        else if (this.error !== null) reject(this.error)
        else if (this.ended) resolve({ value: undefined, done: true })
        else this.waiters.push(attempt)
      }
      attempt()
    })
  }
  getReader() {
    this.locked = true
    return {
      read: () => this._next(),
      cancel: () => {
        this.ended = true
        this.chunks = []
        this._wake()
        return Promise.resolve()
      },
      releaseLock: () => {
        this.locked = false
      },
      closed: Promise.resolve(),
    }
  }
  cancel() {
    this.ended = true
    this.chunks = []
    this._wake()
    return Promise.resolve()
  }
  async _all() {
    this.used = true
    const parts = []
    for (;;) {
      const { value, done } = await this._next()
      if (done) break
      parts.push(value)
    }
    return Buffer.concat(parts)
  }
}

export class Response {
  constructor(body, init) {
    this.status = init !== undefined && init.status !== undefined ? init.status : 200
    this.statusText = init !== undefined && init.statusText !== undefined ? init.statusText : ''
    this.headers = new Headers(init === undefined ? undefined : init.headers)
    this.ok = this.status >= 200 && this.status < 300
    this.redirected = false
    this.type = 'basic'
    this.url = ''
    this.body = new BodyStream()
    if (body !== undefined && body !== null) {
      this.body._push(typeof body === 'string' ? Buffer.from(body) : body)
    }
    if (body !== null) this.body._end()
  }
  get bodyUsed() {
    return this.body !== null && this.body.used
  }
  async arrayBuffer() {
    return this.body._all()
  }
  async bytes() {
    return this.body._all()
  }
  async text() {
    return (await this.body._all()).toString('utf8')
  }
  async json() {
    return JSON.parse(await this.text())
  }
  clone() {
    return this
  }
  static json(data, init) {
    return new Response(JSON.stringify(data), { ...init, headers: { 'content-type': 'application/json', ...(init && init.headers) } })
  }
}

function fetchFailed(cause) {
  const error = new TypeError('fetch failed')
  error.cause = cause
  return error
}

export function fetch(input, init) {
  const url = new URL(typeof input === 'string' ? input : input instanceof URL ? input.href : String(input.url !== undefined ? input.url : input.href))
  const method = init !== undefined && init.method !== undefined ? String(init.method).toUpperCase() : 'GET'
  const given = new Headers(init === undefined ? undefined : init.headers)
  const headers = {}
  headers.host = url.host
  headers.connection = 'keep-alive'
  for (const [k, v] of given.entries()) headers[k] = v
  if (headers.accept === undefined) headers.accept = '*/*'
  if (headers['accept-language'] === undefined) headers['accept-language'] = '*'
  if (headers['sec-fetch-mode'] === undefined) headers['sec-fetch-mode'] = 'cors'
  if (headers['user-agent'] === undefined) headers['user-agent'] = 'node'
  if (headers['accept-encoding'] === undefined) headers['accept-encoding'] = 'gzip, deflate'
  const body = []
  const raw = init === undefined ? undefined : init.body
  if (raw !== undefined && raw !== null) {
    const bytes = typeof raw === 'string' ? Buffer.from(raw) : raw
    body.push(bytes)
    if (typeof raw === 'string' && headers['content-type'] === undefined) headers['content-type'] = 'text/plain;charset=UTF-8'
    headers['content-length'] = String(bytes.length)
  }
  const signal = init === undefined ? undefined : init.signal
  return new Promise((resolve, reject) => {
    if (signal !== undefined && signal !== null && signal.aborted) {
      reject(signal.reason)
      return
    }
    let response = null
    let settled = false
    if (signal !== undefined && signal !== null && signal.addEventListener !== undefined) {
      signal.addEventListener('abort', () => {
        if (!settled) {
          settled = true
          reject(signal.reason)
        } else if (response !== null) response.body._fail(signal.reason)
      })
    }
    const port = url.port === '' ? 80 : Number(url.port)
    deliver(port, url.hostname, { method, path: url.pathname + url.search, headers }, body, {
      head: (head) => {
        response = new Response(null, { status: head.statusCode, statusText: head.statusMessage, headers: head.headers })
        response.url = url.href
        if (!settled) {
          settled = true
          resolve(response)
        }
      },
      data: (bytes) => {
        if (response !== null) response.body._push(bytes)
      },
      end: () => {
        if (response !== null) response.body._end()
      },
      abort: (error) => {
        const e = fetchFailed(Object.assign(new Error('other side closed'), { code: 'UND_ERR_SOCKET' }))
        if (response !== null) response.body._fail(e)
        else if (!settled) {
          settled = true
          reject(e)
        }
      },
      refused: (error) => {
        if (!settled) {
          settled = true
          reject(fetchFailed(error))
        }
      },
    })
  })
}
