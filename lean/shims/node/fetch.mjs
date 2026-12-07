// fetch, Headers and Response for programs run in Lean, over the in-memory network (node:http's
// servers). Bodies stream: `res.body.getReader()` sees each chunk as the server writes it.
import { deliver, STATUS_CODES } from './http.mjs'
import { EventEmitter } from './events.mjs'
import { AbortController } from './abort.mjs'
import { outside } from 'lean:prim'
import { ownConnection } from './_network.mjs'
import { pipeStream, pipeThroughStream } from './web_streams.mjs'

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
  ['@@Symbol.iterator']() {
    return this.entries().values()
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
  pipeTo(writable) {
    return pipeStream(this, writable)
  }
  pipeThrough(pair) {
    return pipeThroughStream(this, pair)
  }
  // `for await (const chunk of response.body)`: the body's chunks; leaving early cancels it
  ['@@Symbol.asyncIterator']() {
    this.locked = true
    return {
      next: () => this._next(),
      return: (value) => {
        this.cancel()
        return Promise.resolve({ value, done: true })
      },
    }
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
  // Two streams that each get every chunk this one does from here on (`clone()`); this one is
  // read through them.
  _tee() {
    const a = new BodyStream()
    const b = new BodyStream()
    const pump = () =>
      this._next().then(
        ({ value, done }) => {
          if (done) {
            a._end()
            b._end()
            return
          }
          a._push(value)
          b._push(value)
          pump()
        },
        (error) => {
          a._fail(error)
          b._fail(error)
        },
      )
    this.locked = true
    pump()
    return [a, b]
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

// `clone()` of a request or response: its body split in two, one half for each.
function splitBody(owner, what) {
  const body = owner._body !== undefined ? owner._body : owner.body
  if (body === null) return [null, null]
  if (owner.bodyUsed || body.locked) throw new TypeError(`${what}.clone: Body has already been consumed.`)
  if (body instanceof BodyStream) return body._tee()
  if (typeof body.tee === 'function') return body.tee()
  outside(`${what}.clone of a body that cannot be split`)
}

// Everything a body holds, read to the end: a response's own stream or a web ReadableStream.
async function readAll(body) {
  if (body === null) return Buffer.alloc(0)
  if (body instanceof BodyStream) return body._all()
  const reader = body.getReader()
  const parts = []
  for (;;) {
    const { value, done } = await reader.read()
    if (done) break
    parts.push(typeof value === 'string' ? Buffer.from(value) : value)
  }
  return Buffer.concat(parts)
}

export class Response {
  // `body` is null, text, bytes, a web ReadableStream, or (from fetch) the stream the wire fills.
  constructor(body, init) {
    this.status = init !== undefined && init.status !== undefined ? init.status : 200
    this.statusText = init !== undefined && init.statusText !== undefined ? init.statusText : ''
    this.headers = new Headers(init === undefined ? undefined : init.headers)
    this.ok = this.status >= 200 && this.status < 300
    this.redirected = false
    this.type = 'default'
    this.url = ''
    if (body === undefined || body === null) this.body = null
    else if (typeof body === 'string' || body instanceof Uint8Array) {
      this.body = new BodyStream()
      this.body._push(typeof body === 'string' ? Buffer.from(body) : body)
      this.body._end()
      if (typeof body === 'string' && !this.headers.has('content-type')) this.headers.set('content-type', 'text/plain;charset=UTF-8')
    } else if (body instanceof BodyStream || (typeof body === 'object' && typeof body.getReader === 'function')) this.body = body
    else outside('a Response body that is not text, bytes or a stream')
  }
  get bodyUsed() {
    if (this.body === null) return false
    return this.body instanceof BodyStream ? this.body.used : this.body._disturbed === true
  }
  async arrayBuffer() {
    return readAll(this.body)
  }
  async bytes() {
    return readAll(this.body)
  }
  async text() {
    return (await readAll(this.body)).toString('utf8')
  }
  async json() {
    return JSON.parse(await this.text())
  }
  clone() {
    const [mine, theirs] = splitBody(this, 'Response')
    const copy = new Response(null, { status: this.status, statusText: this.statusText, headers: this.headers })
    copy.ok = this.ok
    copy.redirected = this.redirected
    copy.type = this.type
    copy.url = this.url
    this.body = mine
    copy.body = theirs
    return copy
  }
  // The body is the serialized bytes (no text content type); `application/json` only when the
  // init's headers have no content type.
  static json(data, init) {
    const text = JSON.stringify(data)
    if (text === undefined) throw new TypeError('Value is not JSON serializable')
    const res = new Response(Buffer.from(text), init)
    if (!res.headers.has('content-type')) res.headers.set('content-type', 'application/json')
    return res
  }
}

const METHODS = ['DELETE', 'GET', 'HEAD', 'OPTIONS', 'POST', 'PUT']

// A web `Request`: a URL, a method, headers, a body (text or bytes) and a signal.
export class Request {
  constructor(input, init) {
    const from = input instanceof Request ? input : undefined
    const opts = init === undefined || init === null ? {} : init
    this.url = from !== undefined ? from.url : new URL(String(input)).href
    const method = opts.method !== undefined ? String(opts.method) : from !== undefined ? from.method : 'GET'
    this.method = METHODS.includes(method.toUpperCase()) ? method.toUpperCase() : method
    this.headers = new Headers(opts.headers !== undefined ? opts.headers : from !== undefined ? from.headers : undefined)
    this.signal = opts.signal !== undefined && opts.signal !== null ? opts.signal
      : from !== undefined ? from.signal : new AbortController().signal
    this.redirect = opts.redirect !== undefined ? opts.redirect : 'follow'
    const body = opts.body !== undefined ? opts.body : null
    if (body !== null && (this.method === 'GET' || this.method === 'HEAD')) {
      throw new TypeError('Request with GET/HEAD method cannot have body.')
    }
    const stream = body !== null && typeof body === 'object' && !(body instanceof Uint8Array) && typeof body.getReader === 'function'
    if (body !== null && !stream && typeof body !== 'string' && !Buffer.isBuffer(body) && !(body instanceof Uint8Array)) {
      outside('a Request body that is not text, bytes or a stream')
    }
    if (typeof body === 'string' && !this.headers.has('content-type')) {
      this.headers.set('content-type', 'text/plain;charset=UTF-8')
    }
    if (from !== undefined && opts.body === undefined) this._body = from.body
    else {
      this._body = body === null ? null : stream ? body : new BodyStream()
      if (body !== null && !stream) {
        this._body._push(typeof body === 'string' ? Buffer.from(body) : body)
        this._body._end()
      }
    }
  }
  get body() {
    return this._body
  }
  clone() {
    const [mine, theirs] = splitBody(this, 'Request')
    const copy = new Request(this)
    this._body = mine
    copy._body = theirs
    return copy
  }
  get bodyUsed() {
    if (this.body === null) return false
    return this.body instanceof BodyStream ? this.body.used : this.body._disturbed === true
  }
  async arrayBuffer() {
    return readAll(this.body)
  }
  async bytes() {
    return this.arrayBuffer()
  }
  async text() {
    return (await this.arrayBuffer()).toString('utf8')
  }
  async json() {
    return JSON.parse(await this.text())
  }
}

function fetchFailed(cause) {
  const error = new TypeError('fetch failed')
  error.cause = cause
  return error
}

// `fetch(request)`: the request's method, headers, signal and body (an `init` overrides them, as
// `new Request(request, init)`); its body is read whole before it is sent.
export function fetch(input, init) {
  if (!(input instanceof Request)) return fetchUrl(input, init)
  const request = init === undefined ? input : new Request(input, init)
  const opts = { method: request.method, headers: request.headers, signal: request.signal }
  if (request.body === null) return fetchUrl(request.url, opts)
  if (request.bodyUsed) return Promise.reject(new TypeError('Body is unusable: Body has already been read'))
  return readAll(request.body).then((bytes) => fetchUrl(request.url, { ...opts, body: bytes }))
}

function fetchUrl(input, init) {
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
    // the stream the wire fills (a clone reads it through branches)
    let stream = null
    let settled = false
    if (signal !== undefined && signal !== null && signal.addEventListener !== undefined) {
      signal.addEventListener('abort', () => {
        if (!settled) {
          settled = true
          reject(signal.reason)
        } else if (response !== null) stream._fail(signal.reason)
        // the connection closes: the server sees its client go
        if (wire.hangup !== undefined) wire.hangup()
      })
    }
    const port = url.port === '' ? 80 : Number(url.port)
    const wire = {
      head: (head) => {
        stream = new BodyStream()
        response = new Response(stream, { status: head.statusCode, statusText: head.statusMessage, headers: head.headers })
        response.type = 'basic'
        response.url = url.href
        if (!settled) {
          settled = true
          resolve(response)
        }
      },
      data: (bytes) => {
        if (response !== null) stream._push(bytes)
      },
      end: () => {
        if (response !== null) stream._end()
      },
      abort: (error) => {
        const e = fetchFailed(Object.assign(new Error('other side closed'), { code: 'UND_ERR_SOCKET' }))
        if (response !== null) stream._fail(e)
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
    }
    // a spawned program that exits closes the connection (its server sees the client go)
    const release = ownConnection(() => {
      if (wire.hangup !== undefined) wire.hangup()
    })
    for (const k of ['end', 'abort', 'refused']) {
      const settle = wire[k]
      wire[k] = (x) => {
        release()
        settle(x)
      }
    }
    deliver(port, url.hostname, { method, path: url.pathname + url.search, headers }, body, wire)
  })
}
