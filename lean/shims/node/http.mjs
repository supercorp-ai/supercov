// node:http for programs run in Lean: servers on the in-memory network, requests and responses as
// streams whose bytes cross as I/O events. Framing follows Node: a response ended in one call
// without a length gets Content-Length; one written in parts is chunked.
import { EventEmitter } from './events.mjs'
import { Readable, Writable } from './stream.mjs'
import { Server as NetServer, Socket } from './net.mjs'
import { lookup, reach, io, refused, ownConnection } from './_network.mjs'
import { queueMicrotask as tickLater, outside, now } from 'lean:prim'

export const STATUS_CODES = {
  100: 'Continue', 101: 'Switching Protocols', 200: 'OK', 201: 'Created', 202: 'Accepted',
  204: 'No Content', 206: 'Partial Content', 301: 'Moved Permanently', 302: 'Found',
  303: 'See Other', 304: 'Not Modified', 307: 'Temporary Redirect', 308: 'Permanent Redirect',
  400: 'Bad Request', 401: 'Unauthorized', 403: 'Forbidden', 404: 'Not Found',
  405: 'Method Not Allowed', 406: 'Not Acceptable', 408: 'Request Timeout', 409: 'Conflict',
  410: 'Gone', 411: 'Length Required', 413: 'Payload Too Large', 415: 'Unsupported Media Type',
  421: 'Misdirected Request', 422: 'Unprocessable Entity', 426: 'Upgrade Required',
  429: 'Too Many Requests', 500: 'Internal Server Error', 501: 'Not Implemented',
  502: 'Bad Gateway', 503: 'Service Unavailable', 504: 'Gateway Timeout',
}

export const METHODS = ['DELETE', 'GET', 'HEAD', 'OPTIONS', 'PATCH', 'POST', 'PUT']

function lowerHeaders(headers) {
  const out = {}
  if (headers === undefined || headers === null) return out
  if (Array.isArray(headers)) {
    for (let i = 0; i + 1 < headers.length; i += 2) out[String(headers[i]).toLowerCase()] = headers[i + 1]
    return out
  }
  for (const k of Object.keys(headers)) if (headers[k] !== undefined) out[k.toLowerCase()] = headers[k]
  return out
}

function byteLength(chunk) {
  if (typeof chunk === 'string') return Buffer.byteLength(chunk)
  return chunk.length
}

export class IncomingMessage extends Readable {
  constructor(socket) {
    super()
    this.socket = socket
    this.connection = socket
    this.headers = {}
    this.rawHeaders = []
    this.trailers = {}
    this.httpVersion = '1.1'
    this.httpVersionMajor = 1
    this.httpVersionMinor = 1
    this.method = undefined
    this.url = undefined
    this.statusCode = undefined
    this.statusMessage = undefined
    this.complete = false
    this.aborted = false
  }
  setTimeout(ms, callback) {
    if (callback) this.once('timeout', callback)
    return this
  }
}

// A response's wire: where its head and body go (the client side), set by the server.
const IN_FLIGHT_LIMIT = 8 * 1024 * 1024

export class ServerResponse extends Writable {
  constructor(req) {
    super()
    this.req = req
    this.socket = req.socket
    this.connection = req.socket
    this.statusCode = 200
    this.statusMessage = undefined
    this.headersSent = false
    this.sendDate = true
    this.finished = false
    this.chunkedEncoding = false
    this._headers = {}
    this._names = {}
    this._wire = null
    this._parts = 0
  }
  setHeader(name, value) {
    if (this.headersSent) {
      const error = new Error('Cannot set headers after they are sent to the client')
      error.code = 'ERR_HTTP_HEADERS_SENT'
      throw error
    }
    const k = String(name).toLowerCase()
    this._headers[k] = value
    this._names[k] = name
    return this
  }
  appendHeader(name, value) {
    const k = String(name).toLowerCase()
    const old = this._headers[k]
    if (old === undefined) return this.setHeader(name, value)
    this._headers[k] = [].concat(old, value)
    return this
  }
  getHeader(name) {
    return this._headers[String(name).toLowerCase()]
  }
  getHeaders() {
    return { ...this._headers }
  }
  getHeaderNames() {
    return Object.keys(this._headers)
  }
  hasHeader(name) {
    return this._headers[String(name).toLowerCase()] !== undefined
  }
  removeHeader(name) {
    if (this.headersSent) {
      const error = new Error('Cannot remove headers after they are sent to the client')
      error.code = 'ERR_HTTP_HEADERS_SENT'
      throw error
    }
    delete this._headers[String(name).toLowerCase()]
  }
  writeHead(statusCode, reason, headers) {
    if (this.headersSent) {
      const error = new Error('Cannot write headers after they are sent to the client')
      error.code = 'ERR_HTTP_HEADERS_SENT'
      throw error
    }
    this.statusCode = statusCode
    if (typeof reason === 'string') this.statusMessage = reason
    else headers = reason
    if (headers !== undefined && headers !== null) {
      const h = lowerHeaders(headers)
      for (const k of Object.keys(h)) this.setHeader(k, h[k])
    }
    this._wroteHead = true
    return this
  }
  flushHeaders() {
    this._sendHead(false, 0)
  }
  // Send the status line and headers; `whole` says the body is complete with `length` bytes.
  _sendHead(whole, length) {
    if (this.headersSent) return
    const headers = { ...this._headers }
    const noBody = this.statusCode === 204 || this.statusCode === 304 || this.req.method === 'HEAD'
    if (!noBody && headers['content-length'] === undefined && headers['transfer-encoding'] === undefined) {
      if (whole) headers['content-length'] = String(length)
      else {
        headers['transfer-encoding'] = 'chunked'
        this.chunkedEncoding = true
      }
    }
    headers['date'] = 'Thu, 01 Jan 2026 00:00:00 GMT'
    headers['connection'] = 'keep-alive'
    // the server's keepAliveTimeout, in whole seconds, as a hint to the client
    const keepAlive = this._server === undefined ? 5000 : this._server.keepAliveTimeout
    if (typeof keepAlive === 'number' && keepAlive > 0) headers['keep-alive'] = `timeout=${Math.floor(keepAlive / 1000)}`
    this.headersSent = true
    const head = {
      statusCode: this.statusCode,
      statusMessage: this.statusMessage === undefined ? STATUS_CODES[this.statusCode] || 'unknown' : this.statusMessage,
      headers,
    }
    const wire = this._wire
    io(() => wire.head(head))
  }
  _write(chunk, encoding, callback) {
    const bytes = typeof chunk === 'string' ? Buffer.from(chunk, encoding) : chunk
    if (!this.headersSent) this._sendHead(false, 0)
    const wire = this._wire
    if (bytes.length > 0) {
      // how much a response can write before the connection pushes back depends on the OS's
      // socket buffers: past 8 MiB written and not yet delivered (a loop writing until `write`
      // returns false) is outside
      this._inFlight = (this._inFlight ?? 0) + bytes.length
      if (this._inFlight > IN_FLIGHT_LIMIT) outside('an HTTP response written past 8 MiB without yielding (backpressure from OS socket buffers)')
      io(() => {
        this._inFlight -= bytes.length
        wire.data(bytes)
      })
    }
    callback()
  }
  write(chunk, encoding, callback) {
    this._parts++
    return super.write(chunk, encoding, callback)
  }
  end(chunk, encoding, callback) {
    if (this.writableEnded) return super.end(undefined, undefined, typeof chunk === 'function' ? chunk : callback)
    const hasChunk = chunk !== undefined && chunk !== null && typeof chunk !== 'function'
    if (!this.headersSent && this._parts === 0) this._sendHead(true, hasChunk ? byteLength(chunk) : 0)
    const r = super.end(chunk, encoding, callback)
    this.finished = true
    const wire = this._wire
    io(() => wire.end())
    return r
  }
  setTimeout(ms, callback) {
    if (callback) this.once('timeout', callback)
    return this
  }
  destroy(error) {
    const wire = this._wire
    if (!this.writableFinished) io(() => wire.abort(error))
    return super.destroy(error)
  }
}

export class Server extends NetServer {
  constructor(options, handler) {
    super()
    if (typeof options === 'function') handler = options
    if (handler !== undefined) this.on('request', handler)
    this.keepAliveTimeout = 5000
    this.headersTimeout = 60000
    this.requestTimeout = 300000
    this.timeout = 0
    this.maxHeadersCount = null
  }
  setTimeout(ms, callback) {
    this.timeout = ms
    if (callback) this.on('timeout', callback)
    return this
  }
  closeAllConnections() {
    for (const s of this._connections) s.destroy()
  }
  closeIdleConnections() {}
  // One request from a client: `wire` receives the response.
  _request(head, body, wire, from) {
    const clientSocket = new Socket()
    const socket = this._accept(clientSocket, from)
    if (from === undefined || from === 'loopback') socket.remoteAddress = '127.0.0.1'
    const req = new IncomingMessage(socket)
    req.method = head.method
    req.url = head.path
    req.headers = head.headers
    for (const k of Object.keys(head.headers)) req.rawHeaders.push(k, String(head.headers[k]))
    const res = new ServerResponse(req)
    res._server = this
    res._wire = {
      head: wire.head,
      data: wire.data,
      end: () => {
        wire.end()
        socket.destroy()
      },
      abort: (error) => {
        wire.abort(error)
        socket.destroy()
      },
    }
    // The client went away (an aborted fetch, a destroyed request) before the response ended:
    // what it would still have received goes nowhere, and the request and response close.
    wire.hangup = () =>
      io(() => {
        if (res.writableFinished || res.destroyed) return
        res._wire = { head() {}, data() {}, end() {}, abort() {} }
        req.aborted = true
        req.emit('aborted')
        // the response closes before the request, as on Node
        res.destroy()
        req.destroy()
        socket.destroy()
      })
    if (head.headers.upgrade !== undefined && this.listenerCount('upgrade') > 0) {
      // The connection is the server's from here: what it writes on `socket` reaches the client
      // as bytes (a `101 Switching Protocols` head and the new protocol, or a refusal).
      if (wire.upgrade !== undefined) wire.upgrade(clientSocket)
      this.emit('upgrade', req, socket, Buffer.alloc(0))
      return { req, res }
    }
    this.emit('request', req, res)
    for (const chunk of body) io(() => req.push(chunk))
    io(() => {
      req.complete = true
      req.push(null)
    })
    return { req, res }
  }
}

export function createServer(options, handler) {
  return new Server(options, handler)
}

// Send a request to whatever listens on `port`. `wire.refused(error)` when nothing does.
export function deliver(port, host, head, body, wire) {
  io(() => {
    const server = lookup(port)
    const from = server instanceof Server && server.listening ? reach(server, host) : undefined
    if (from === undefined) {
      wire.refused(refused(port, host))
      return
    }
    server._request(head, body, wire, from)
  })
}

function parseTarget(input, options) {
  let protocol = 'http:'
  let hostname = 'localhost'
  let port = 80
  let path = '/'
  let method = 'GET'
  let headers = {}
  let agent
  const apply = (o) => {
    if (o === undefined || o === null) return
    if (o.protocol !== undefined) protocol = o.protocol
    if (o.hostname !== undefined) hostname = o.hostname
    else if (o.host !== undefined) hostname = String(o.host).split(':')[0]
    if (o.port !== undefined && o.port !== '') port = Number(o.port)
    if (o.path !== undefined) path = o.path
    if (o.method !== undefined) method = String(o.method).toUpperCase()
    if (o.headers !== undefined) headers = lowerHeaders(o.headers)
    if (o.agent !== undefined) agent = o.agent
  }
  if (typeof input === 'string' || (input !== null && typeof input === 'object' && input.href !== undefined)) {
    const u = new URL(String(typeof input === 'string' ? input : input.href))
    protocol = u.protocol
    hostname = u.hostname
    port = u.port === '' ? 80 : Number(u.port)
    path = u.pathname + u.search
    apply(options)
  } else apply(input)
  return { protocol, hostname, port, path, method, headers, agent }
}

export class ClientRequest extends Writable {
  constructor(target, callback) {
    super()
    this.method = target.method
    this.path = target.path
    this.host = target.hostname
    this._target = target
    this._headers = { host: `${target.hostname}:${target.port}`, ...target.headers }
    this._body = []
    this.aborted = false
    this.reusedSocket = false
    this.socket = new Socket()
    if (callback !== undefined) this.once('response', callback)
  }
  setHeader(name, value) {
    this._headers[String(name).toLowerCase()] = value
  }
  getHeader(name) {
    return this._headers[String(name).toLowerCase()]
  }
  removeHeader(name) {
    delete this._headers[String(name).toLowerCase()]
  }
  setTimeout(ms, callback) {
    if (callback) this.once('timeout', callback)
    return this
  }
  setNoDelay() {}
  setSocketKeepAlive() {}
  flushHeaders() {}
  _write(chunk, encoding, callback) {
    this._body.push(typeof chunk === 'string' ? Buffer.from(chunk, encoding) : chunk)
    callback()
  }
  end(chunk, encoding, callback) {
    const r = super.end(chunk, encoding, callback)
    const headers = { ...this._headers }
    const length = this._body.reduce((n, b) => n + b.length, 0)
    if (length > 0 && headers['content-length'] === undefined && headers['transfer-encoding'] === undefined)
      headers['content-length'] = String(length)
    if (headers.connection === undefined) headers.connection = 'keep-alive'
    // a keep-alive agent's idle connection to the same server, while the server keeps it open
    const agent = this._target.agent
    const pooled = agent instanceof Agent && agent.keepAlive
    const key = `${this._target.hostname}:${this._target.port}`
    if (pooled) this.reusedSocket = agent._reuse(key, lookup(this._target.port))
    let res = null
    const wire = {
      head: (head) => {
        if (this.aborted) return
        res = new IncomingMessage(this.socket)
        res.statusCode = head.statusCode
        res.statusMessage = head.statusMessage
        res.headers = head.headers
        for (const k of Object.keys(head.headers)) res.rawHeaders.push(k, String(head.headers[k]))
        this.emit('response', res)
      },
      data: (bytes) => {
        if (res !== null && !this.aborted) res.push(bytes)
      },
      end: () => {
        if (res !== null && !this.aborted) {
          res.complete = true
          res.push(null)
          // the connection goes back to the agent, idle
          if (pooled && res.headers.connection !== 'close') agent._release(key, lookup(this._target.port), res.headers['keep-alive'])
        }
        this.emit('close')
      },
      abort: (error) => {
        const reset = (message) => Object.assign(new Error(message), { code: 'ECONNRESET' })
        if (res !== null) {
          // a response cut off after its head: 'aborted', and an ECONNRESET 'aborted' error that
          // Node emits only to a response with 'error' listeners (IncomingMessage's onError)
          res.aborted = true
          res.emit('aborted')
          const e = error === undefined || error === null ? reset('aborted') : error
          res.destroy(res.listenerCount('error') > 0 ? e : undefined)
        } else this.emit('error', error === undefined || error === null ? reset('socket hang up') : error)
        this.emit('close')
      },
      refused: (error) => {
        this.emit('error', error)
        this.emit('close')
      },
      // An upgrade request the server took: its answer arrives as bytes on `socket`. A `101`
      // is the request's `upgrade` event (the socket and what followed the head); any other
      // status is an ordinary response.
      upgrade: (socket) => {
        let pending = Buffer.alloc(0)
        const onData = (chunk) => {
          if (res === null) {
            pending = Buffer.concat([pending, chunk])
            const i = pending.indexOf('\r\n\r\n')
            if (i < 0) return
            const lines = pending.toString('latin1', 0, i).split('\r\n')
            const rest = pending.subarray(i + 4)
            const status = /^HTTP\/1\.[01] (\d{3})(?: (.*))?$/.exec(lines[0])
            if (status === null) outside(`an upgrade answer that is not HTTP: ${lines[0]}`)
            res = new IncomingMessage(socket)
            res.statusCode = Number(status[1])
            res.statusMessage = status[2] === undefined ? '' : status[2]
            for (const line of lines.slice(1)) {
              const c = line.indexOf(':')
              const name = line.slice(0, c).trim()
              const value = line.slice(c + 1).trim()
              res.rawHeaders.push(name, value)
              const k = name.toLowerCase()
              res.headers[k] = res.headers[k] === undefined ? value : `${res.headers[k]}, ${value}`
            }
            if (res.statusCode === 101) {
              socket.removeListener('data', onData)
              socket.removeListener('end', onEnd)
              if (this.listenerCount('upgrade') > 0) this.emit('upgrade', res, socket, rest)
              else socket.destroy()
              return
            }
            this.emit('response', res)
            chunk = rest
          }
          if (chunk.length > 0 && !this.aborted) res.push(chunk)
        }
        const onEnd = () => {
          if (res === null) {
            this.emit('error', Object.assign(new Error('socket hang up'), { code: 'ECONNRESET' }))
          } else if (!this.aborted) {
            res.complete = true
            res.push(null)
          }
          this.emit('close')
        }
        socket.on('data', onData)
        socket.on('end', onEnd)
      },
    }
    this._wire = wire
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
    deliver(this._target.port, this._target.hostname, { method: this.method, path: this.path, headers }, this._body, wire)
    return r
  }
  abort() {
    this.aborted = true
    this.destroy()
  }
  destroy(error) {
    this.aborted = true
    if (this._wire !== undefined && this._wire.hangup !== undefined) this._wire.hangup()
    if (error) tickLater(() => this.emit('error', error))
    return super.destroy()
  }
}

export function request(input, options, callback) {
  if (typeof options === 'function') {
    callback = options
    options = undefined
  }
  return new ClientRequest(parseTarget(input, options), callback)
}

export function get(input, options, callback) {
  const req = request(input, options, callback)
  req.end()
  return req
}

// An agent's connections: with `keepAlive`, one that went idle is used again by the next
// request to the same server, unless the server closed it (its `keepAliveTimeout` passed, or it
// stopped listening) or the agent was destroyed.
export class Agent {
  constructor(options) {
    this.options = options
    this.keepAlive = options !== undefined && options !== null && options.keepAlive === true
    this._idle = new Map()
  }
  // A connection whose response ended: the server keeps it for its keepAliveTimeout. The agent
  // drops it when the server's `Keep-Alive: timeout=N` hint less a second is not positive, and
  // with its own `timeout` option keeps it at most that long (or the hint less a second).
  _release(key, server, hint) {
    if (server === undefined) return
    let limit = server.keepAliveTimeout
    let agentTimeout = this.options !== undefined && this.options !== null && this.options.timeout ? this.options.timeout : 0
    const m = hint === undefined ? null : /^timeout=(\d+)/.exec(hint)
    if (m !== null) {
      const hinted = Number(m[1]) * 1000 - 1000
      if (hinted <= 0) return
      if (hinted < agentTimeout) agentTimeout = hinted
    }
    if (agentTimeout > 0 && agentTimeout < limit) limit = agentTimeout
    this._idle.set(key, { server, at: now(), limit })
  }
  _reuse(key, server) {
    const idle = this._idle.get(key)
    if (idle === undefined) return false
    this._idle.delete(key)
    return idle.server === server && server.listening && now() - idle.at < idle.limit
  }
  destroy() {
    this._idle.clear()
  }
}
export const globalAgent = new Agent()

export default { STATUS_CODES, METHODS, IncomingMessage, ServerResponse, Server, createServer, ClientRequest, request, get, Agent, globalAgent }
