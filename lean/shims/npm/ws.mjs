// ws 8 for programs run in Lean: `WebSocket` clients and `WebSocketServer`s over the in-memory
// network (node:http upgrades), with RFC 6455 frames on the socket, ws's opening handshake
// checks and refusals, and its closing handshake and event order. Outside the model:
// permessage-deflate (servers here do not accept it, as ws's default), redirects, IPC URLs,
// and frames ws would refuse as invalid.
import { EventEmitter } from 'node:events'
import { createServer, request, STATUS_CODES } from 'node:http'
import { createHash } from 'node:crypto'
import { outside } from 'lean:prim'
import { io } from '../node/_network.mjs'

const GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11'
const CONNECTING = 0
const OPEN = 1
const CLOSING = 2
const CLOSED = 3
const READY_STATES = ['CONNECTING', 'OPEN', 'CLOSING', 'CLOSED']
const EMPTY = Buffer.alloc(0)
const KEY = /^[+/0-9A-Za-z]{22}==$/
const TOKEN = /^[!#$%&'*+\-.0-9A-Z^_`|a-z~]+$/

// Keys and masks are random in ws; here they come from a counter (like the model's
// `randomUUID`): only the peer reads them, and it reads them back exactly.
let counter = 0
function randomBytes(n) {
  const out = []
  for (let i = 0; i < n; i++) {
    counter = (counter + 1) % 256
    out.push(counter)
  }
  return Buffer.from(out)
}

function accept(key) {
  return createHash('sha1').update(key + GUID).digest('base64')
}

function toBuffer(data) {
  if (Buffer.isBuffer(data)) return data
  if (typeof data === 'string') return Buffer.from(data)
  if (data instanceof Uint8Array) return Buffer.from(data)
  outside('a WebSocket payload that is not a string or Buffer')
}

// ## Frames (RFC 6455 §5.2)

function frame(opcode, payload, mask) {
  const len = payload.length
  const head = [0x80 | opcode]
  const m = mask ? 0x80 : 0
  if (len < 126) head.push(m | len)
  else if (len < 65536) head.push(m | 126, Math.floor(len / 256), len % 256)
  else {
    head.push(m | 127, 0, 0, 0, 0)
    let rest = len
    const low = []
    for (let i = 0; i < 4; i++) {
      low.unshift(rest % 256)
      rest = Math.floor(rest / 256)
    }
    head.push(...low)
  }
  if (!mask) return Buffer.concat([Buffer.from(head), payload])
  const key = randomBytes(4)
  const masked = []
  for (let i = 0; i < len; i++) masked.push(payload[i] ^ key[i % 4])
  for (let i = 0; i < 4; i++) head.push(key[i])
  return Buffer.concat([Buffer.from(head), Buffer.from(masked)])
}

// Frames as they arrive: complete ones go to `ws`, a partial one waits for more bytes.
class Receiver {
  constructor(ws, isServer) {
    this.ws = ws
    this.isServer = isServer
    this.buffer = EMPTY
    this.fragments = []
    this.fragmentedOpcode = 0
    this.ended = false
  }
  write(chunk) {
    this.buffer = this.buffer.length === 0 ? chunk : Buffer.concat([this.buffer, chunk])
    while (!this.ended) {
      const b = this.buffer
      if (b.length < 2) return
      const fin = (b[0] & 0x80) !== 0
      if ((b[0] & 0x70) !== 0) outside('a WebSocket frame with RSV bits set')
      const opcode = b[0] & 0x0f
      const masked = (b[1] & 0x80) !== 0
      if (masked !== this.isServer) outside('a WebSocket frame masked against the protocol')
      let len = b[1] & 0x7f
      let at = 2
      if (len === 126) {
        if (b.length < 4) return
        len = b[2] * 256 + b[3]
        at = 4
      } else if (len === 127) {
        if (b.length < 10) return
        if (b[2] !== 0 || b[3] !== 0 || b[4] !== 0 || b[5] !== 0) outside('a WebSocket frame over 4 GiB')
        len = ((b[6] * 256 + b[7]) * 256 + b[8]) * 256 + b[9]
        at = 10
      }
      const keyAt = at
      if (masked) at += 4
      if (b.length < at + len) return
      let payload = b.subarray(at, at + len)
      if (masked) {
        const out = []
        for (let i = 0; i < len; i++) out.push(payload[i] ^ b[keyAt + (i % 4)])
        payload = Buffer.from(out)
      }
      this.buffer = b.subarray(at + len)
      this.frame(fin, opcode, payload)
    }
  }
  frame(fin, opcode, payload) {
    const ws = this.ws
    if (opcode >= 8) {
      if (!fin || payload.length > 125) outside('a fragmented or oversized WebSocket control frame')
      if (opcode === 8) {
        this.ended = true
        if (payload.length === 0) return ws._concluded(1005, EMPTY)
        if (payload.length === 1) outside('a WebSocket close frame with a one-byte payload')
        return ws._concluded(payload[0] * 256 + payload[1], payload.subarray(2))
      }
      if (opcode === 9) return ws._pinged(payload)
      if (opcode === 10) return ws.emit('pong', payload)
      outside(`a WebSocket frame with opcode ${opcode}`)
    }
    if (opcode === 0) {
      if (this.fragmentedOpcode === 0) outside('a WebSocket continuation frame with nothing to continue')
    } else if (opcode === 1 || opcode === 2) {
      if (this.fragmentedOpcode !== 0) outside('a WebSocket data frame inside a fragmented message')
      this.fragmentedOpcode = opcode
    } else outside(`a WebSocket frame with opcode ${opcode}`)
    this.fragments.push(payload)
    if (!fin) return
    const data = this.fragments.length === 1 ? this.fragments[0] : Buffer.concat(this.fragments)
    const isBinary = this.fragmentedOpcode === 2
    this.fragments = []
    this.fragmentedOpcode = 0
    ws.emit('message', data, isBinary)
  }
}

// ## WebSocket

export class WebSocket extends EventEmitter {
  constructor(address, protocols, options) {
    super()
    this._binaryType = 'nodebuffer'
    this._closeCode = 1006
    this._closeFrameReceived = false
    this._closeFrameSent = false
    this._closeMessage = EMPTY
    this._closeTimer = null
    this._errorEmitted = false
    this._extensions = {}
    this._paused = false
    this._protocol = ''
    this._readyState = CONNECTING
    this._receiver = null
    this._socket = null
    this._req = null
    this._url = undefined
    this._bufferedAmount = 0
    if (address !== null) {
      this._isServer = false
      this._autoPong = true
      if (protocols === undefined) protocols = []
      else if (!Array.isArray(protocols)) {
        if (typeof protocols === 'object' && protocols !== null) {
          options = protocols
          protocols = []
        } else protocols = [protocols]
      }
      initAsClient(this, address, protocols, options === undefined ? {} : options)
    } else {
      this._isServer = true
      this._autoPong = options === undefined || options.autoPong !== false
    }
  }
  get binaryType() {
    return this._binaryType
  }
  set binaryType(type) {
    if (type !== 'nodebuffer') outside(`WebSocket binaryType ${type}`)
  }
  get bufferedAmount() {
    return this._socket === null ? this._bufferedAmount : 0
  }
  get extensions() {
    return ''
  }
  get isPaused() {
    return this._paused
  }
  get protocol() {
    return this._protocol
  }
  get readyState() {
    return this._readyState
  }
  get url() {
    return this._url
  }
  setSocket(socket, head) {
    const receiver = new Receiver(this, this._isServer)
    this._receiver = receiver
    this._socket = socket
    socket.setTimeout(0)
    socket.setNoDelay()
    const onData = (chunk) => {
      if (!receiver.ended) receiver.write(chunk)
    }
    this._onData = onData
    socket.on('data', onData)
    socket.on('end', () => {
      this._readyState = CLOSING
      receiver.ended = true
      socket.end()
    })
    socket.on('error', () => {
      this._readyState = CLOSING
      socket.destroy()
    })
    socket.on('close', () => {
      this._readyState = CLOSING
      socket.removeListener('data', onData)
      if (this._closeTimer !== null) clearTimeout(this._closeTimer)
      this.emitClose()
    })
    if (head.length > 0) receiver.write(head)
    this._readyState = OPEN
    this.emit('open')
  }
  emitClose() {
    if (this._readyState === CLOSED) return
    this._readyState = CLOSED
    this.emit('close', this._closeCode, this._closeMessage)
  }
  _concluded(code, reason) {
    this._closeFrameReceived = true
    this._closeCode = code
    this._closeMessage = reason.length === 0 ? EMPTY : Buffer.from(reason)
    this._socket.removeListener('data', this._onData)
    if (code === 1005) this.close()
    // Node's global WebSocket echoes the status code only
    else if (this._whatwg) this.close(code)
    else this.close(code, reason)
  }
  _pinged(data) {
    if (this._autoPong && this._readyState === OPEN) this._write(10, data, null)
    this.emit('ping', data)
  }
  _write(opcode, payload, cb) {
    const bytes = frame(opcode, payload, !this._isServer)
    this._socket.write(bytes)
    if (cb) io(() => cb(null))
  }
  close(code, data) {
    if (this._readyState === CLOSED) return
    if (this._readyState === CONNECTING) {
      abortHandshake(this, this._req, 'WebSocket was closed before the connection was established')
      return
    }
    if (this._readyState === CLOSING) {
      if (this._closeFrameSent && this._closeFrameReceived) this._socket.end()
      return
    }
    let payload = EMPTY
    if (code !== undefined) {
      if (typeof code !== 'number' || !validCloseCode(code))
        throw new TypeError('First argument must be a valid error code number')
      const reason = data === undefined || data === null ? EMPTY : toBuffer(data)
      if (reason.length > 123) throw new RangeError('The message must not be greater than 123 bytes')
      payload = Buffer.concat([Buffer.from([Math.floor(code / 256), code % 256]), reason])
    }
    this._readyState = CLOSING
    this._write(8, payload, null)
    this._closeFrameSent = true
    if (this._closeFrameReceived) this._socket.end()
    const socket = this._socket
    this._closeTimer = setTimeout(() => socket.destroy(), 30000)
  }
  terminate() {
    if (this._readyState === CLOSED) return
    if (this._readyState === CONNECTING) {
      abortHandshake(this, this._req, 'WebSocket was closed before the connection was established')
      return
    }
    if (this._socket !== null) {
      this._readyState = CLOSING
      this._socket.destroy()
    }
  }
  send(data, options, cb) {
    if (this._readyState === CONNECTING) throw new Error('WebSocket is not open: readyState 0 (CONNECTING)')
    if (typeof options === 'function') {
      cb = options
      options = {}
    }
    if (typeof data === 'number') data = data.toString()
    if (this._readyState !== OPEN) {
      sendAfterClose(this, data, cb)
      return
    }
    const binary = options !== undefined && options.binary !== undefined ? options.binary : typeof data !== 'string'
    if (options !== undefined && options.fin === false) outside('a fragmented WebSocket send')
    this._write(binary ? 2 : 1, data ? toBuffer(data) : EMPTY, cb)
  }
  ping(data, mask, cb) {
    if (this._readyState === CONNECTING) throw new Error('WebSocket is not open: readyState 0 (CONNECTING)')
    if (typeof data === 'function') {
      cb = data
      data = undefined
    } else if (typeof mask === 'function') cb = mask
    if (typeof data === 'number') data = data.toString()
    if (this._readyState !== OPEN) {
      sendAfterClose(this, data, cb)
      return
    }
    this._write(9, data ? toBuffer(data) : EMPTY, cb)
  }
  pong(data, mask, cb) {
    if (this._readyState === CONNECTING) throw new Error('WebSocket is not open: readyState 0 (CONNECTING)')
    if (typeof data === 'function') {
      cb = data
      data = undefined
    } else if (typeof mask === 'function') cb = mask
    if (typeof data === 'number') data = data.toString()
    if (this._readyState !== OPEN) {
      sendAfterClose(this, data, cb)
      return
    }
    this._write(10, data ? toBuffer(data) : EMPTY, cb)
  }
  pause() {
    if (this._readyState === CONNECTING || this._readyState === CLOSED) return
    this._paused = true
    this._socket.pause()
  }
  resume() {
    if (this._readyState === CONNECTING || this._readyState === CLOSED) return
    this._paused = false
    this._socket.resume()
  }
}

WebSocket.CONNECTING = CONNECTING
WebSocket.OPEN = OPEN
WebSocket.CLOSING = CLOSING
WebSocket.CLOSED = CLOSED

function validCloseCode(code) {
  return (code >= 1000 && code <= 1014 && code !== 1004 && code !== 1005 && code !== 1006) || (code >= 3000 && code <= 4999)
}

function sendAfterClose(ws, data, cb) {
  if (data) ws._bufferedAmount += toBuffer(data).length
  if (cb) {
    const error = new Error(`WebSocket is not open: readyState ${ws._readyState} (${READY_STATES[ws._readyState]})`)
    process.nextTick(cb, error)
  }
}

function emitErrorAndClose(ws, error) {
  ws._readyState = CLOSING
  ws._errorEmitted = true
  ws.emit('error', error)
  ws.emitClose()
}

// A client handshake that failed: the request aborted, the error and `close` on the next tick.
function abortHandshake(ws, stream, message) {
  ws._readyState = CLOSING
  const error = new Error(message)
  if (stream !== null && stream.setHeader !== undefined) {
    stream.abort()
    process.nextTick(emitErrorAndClose, ws, error)
  } else {
    stream.destroy(error)
    stream.once('error', (e) => ws.emit('error', e))
    stream.once('close', () => ws.emitClose())
  }
}

function initAsClient(ws, address, protocols, options) {
  let url
  if (address instanceof URL) url = address
  else {
    try {
      url = new URL(address)
    } catch {
      throw new SyntaxError(`Invalid URL: ${address}`)
    }
  }
  if (url.protocol === 'http:' || url.protocol === 'https:') {
    url = new URL(url.href)
    url.protocol = url.protocol === 'http:' ? 'ws:' : 'wss:'
  }
  ws._url = url.href
  if (url.protocol === 'wss:') outside('a wss: WebSocket (TLS)')
  if (url.protocol !== 'ws:')
    throw new SyntaxError('The URL\'s protocol must be one of "ws:", "wss:", "http:", "https:", or "ws+unix:"')
  if (url.hash) throw new SyntaxError('The URL contains a fragment identifier')
  if (options.followRedirects) outside('WebSocket redirects')
  const key = randomBytes(16).toString('base64')
  const set = new Set()
  // Node's global WebSocket (undici) sends its own opening handshake: these headers, in order.
  const whatwg = options._whatwg === true
  ws._whatwg = whatwg
  const headers = whatwg ? {
    connection: 'upgrade',
    upgrade: 'websocket',
    'sec-websocket-key': key,
    'sec-websocket-version': '13',
  } : {
    ...(options.headers === undefined ? {} : options.headers),
    'Sec-WebSocket-Version': options.protocolVersion === undefined ? 13 : options.protocolVersion,
    'Sec-WebSocket-Key': key,
    Connection: 'Upgrade',
    Upgrade: 'websocket',
  }
  if (!whatwg && options.perMessageDeflate !== false) headers['Sec-WebSocket-Extensions'] = 'permessage-deflate; client_max_window_bits'
  if (protocols.length > 0) {
    for (const p of protocols) {
      if (typeof p !== 'string' || !TOKEN.test(p) || set.has(p))
        throw new SyntaxError('An invalid or duplicated subprotocol was specified')
      set.add(p)
    }
    if (whatwg) headers['sec-websocket-protocol'] = protocols.join(', ')
    else headers['Sec-WebSocket-Protocol'] = protocols.join(',')
  }
  if (whatwg) {
    headers['sec-websocket-extensions'] = 'permessage-deflate; client_max_window_bits'
    headers.accept = '*/*'
    headers['accept-language'] = '*'
    headers['sec-fetch-mode'] = 'websocket'
    headers['user-agent'] = 'node'
    headers.pragma = 'no-cache'
    headers['cache-control'] = 'no-cache'
    headers['accept-encoding'] = 'gzip, deflate'
  }
  if (options.origin) headers.Origin = options.origin
  if (url.username || url.password) outside('WebSocket URL credentials')
  const host = url.hostname.startsWith('[') ? url.hostname.slice(1, -1) : url.hostname
  let req = request({ host, port: url.port || 80, path: url.pathname + url.search, method: 'GET', headers })
  ws._req = req
  req.on('error', (error) => {
    if (req === null || req.aborted) return
    req = ws._req = null
    emitErrorAndClose(ws, error)
  })
  req.on('response', (res) => {
    if (!ws.emit('unexpected-response', req, res)) abortHandshake(ws, req, `Unexpected server response: ${res.statusCode}`)
  })
  req.on('upgrade', (res, socket, head) => {
    ws.emit('upgrade', res)
    if (ws._readyState !== CONNECTING) return
    req = ws._req = null
    const upgrade = res.headers.upgrade
    if (upgrade === undefined || upgrade.toLowerCase() !== 'websocket') {
      abortHandshake(ws, socket, 'Invalid Upgrade header')
      return
    }
    if (res.headers['sec-websocket-accept'] !== accept(key)) {
      abortHandshake(ws, socket, 'Invalid Sec-WebSocket-Accept header')
      return
    }
    const serverProtocol = res.headers['sec-websocket-protocol']
    let problem
    if (serverProtocol !== undefined) {
      if (set.size === 0) problem = 'Server sent a subprotocol but none was requested'
      else if (!set.has(serverProtocol)) problem = 'Server sent an invalid subprotocol'
    } else if (set.size > 0) problem = 'Server sent no subprotocol'
    if (problem !== undefined) {
      abortHandshake(ws, socket, problem)
      return
    }
    if (serverProtocol) ws._protocol = serverProtocol
    if (res.headers['sec-websocket-extensions'] !== undefined) outside('a WebSocket extension the server accepted')
    ws.setSocket(socket, head)
  })
  req.end()
}

// ## WebSocketServer

function abortServerHandshake(socket, code, message, headers) {
  const body = message || STATUS_CODES[code]
  const all = { Connection: 'close', 'Content-Type': 'text/html', 'Content-Length': Buffer.byteLength(body), ...headers }
  socket.once('finish', () => socket.destroy())
  socket.end(
    `HTTP/1.1 ${code} ${STATUS_CODES[code]}\r\n` +
      Object.keys(all)
        .map((h) => `${h}: ${all[h]}`)
        .join('\r\n') +
      '\r\n\r\n' +
      body,
  )
}

function abortOrClientError(server, req, socket, code, message, headers) {
  if (server.listenerCount('wsClientError') > 0) server.emit('wsClientError', new Error(message), socket, req)
  else abortServerHandshake(socket, code, message, headers)
}

function parseProtocols(header) {
  const set = new Set()
  for (const p of header.split(',')) {
    const t = p.trim()
    if (!TOKEN.test(t) || set.has(t)) throw new SyntaxError('Invalid Sec-WebSocket-Protocol header')
    set.add(t)
  }
  return set
}

const RUNNING = 0
const SERVER_CLOSING = 1
const SERVER_CLOSED = 2

export class WebSocketServer extends EventEmitter {
  constructor(options, callback) {
    super()
    options = {
      autoPong: true,
      clientTracking: true,
      handleProtocols: null,
      maxPayload: 100 * 1024 * 1024,
      noServer: false,
      path: null,
      perMessageDeflate: false,
      port: null,
      server: null,
      verifyClient: null,
      ...options,
    }
    if (
      (options.port == null && !options.server && !options.noServer) ||
      (options.port != null && (options.server || options.noServer)) ||
      (options.server && options.noServer)
    )
      throw new TypeError('One and only one of the "port", "server", or "noServer" options must be specified')
    if (options.perMessageDeflate) outside('a WebSocketServer with permessage-deflate')
    this._server = null
    this._removeListeners = null
    if (options.port != null) {
      this._server = createServer((req, res) => {
        const body = STATUS_CODES[426]
        res.writeHead(426, { 'Content-Length': body.length, 'Content-Type': 'text/plain' })
        res.end(body)
      })
      this._server.listen(options.port, options.host, callback)
    } else if (options.server) this._server = options.server
    if (this._server !== null) {
      const server = this._server
      const listening = () => this.emit('listening')
      const error = (e) => this.emit('error', e)
      const upgrade = (req, socket, head) => this.handleUpgrade(req, socket, head, (ws) => this.emit('connection', ws, req))
      server.on('listening', listening)
      server.on('error', error)
      server.on('upgrade', upgrade)
      this._removeListeners = () => {
        server.removeListener('listening', listening)
        server.removeListener('error', error)
        server.removeListener('upgrade', upgrade)
      }
    }
    if (options.clientTracking) {
      this.clients = new Set()
      this._shouldEmitClose = false
    }
    this.options = options
    this._state = RUNNING
  }
  address() {
    if (this.options.noServer) throw new Error('The server is operating in "noServer" mode')
    return this._server === null ? null : this._server.address()
  }
  close(cb) {
    if (this._state === SERVER_CLOSED) {
      if (cb) this.once('close', () => cb(new Error('The server is not running')))
      process.nextTick(() => this._emitClose())
      return
    }
    if (cb) this.once('close', cb)
    if (this._state === SERVER_CLOSING) return
    this._state = SERVER_CLOSING
    if (this.options.noServer || this.options.server) {
      if (this._server !== null) {
        this._removeListeners()
        this._removeListeners = this._server = null
      }
      if (this.clients && this.clients.size > 0) this._shouldEmitClose = true
      else process.nextTick(() => this._emitClose())
    } else {
      const server = this._server
      this._removeListeners()
      this._removeListeners = this._server = null
      server.close(() => this._emitClose())
    }
  }
  _emitClose() {
    this._state = SERVER_CLOSED
    this.emit('close')
  }
  shouldHandle(req) {
    if (this.options.path) {
      const i = req.url.indexOf('?')
      const pathname = i !== -1 ? req.url.slice(0, i) : req.url
      if (pathname !== this.options.path) return false
    }
    return true
  }
  handleUpgrade(req, socket, head, cb) {
    const key = req.headers['sec-websocket-key']
    const upgrade = req.headers.upgrade
    const version = +req.headers['sec-websocket-version']
    if (req.method !== 'GET') return abortOrClientError(this, req, socket, 405, 'Invalid HTTP method')
    if (upgrade === undefined || upgrade.toLowerCase() !== 'websocket')
      return abortOrClientError(this, req, socket, 400, 'Invalid Upgrade header')
    if (key === undefined || !KEY.test(key))
      return abortOrClientError(this, req, socket, 400, 'Missing or invalid Sec-WebSocket-Key header')
    if (version !== 13 && version !== 8)
      return abortOrClientError(this, req, socket, 400, 'Missing or invalid Sec-WebSocket-Version header', {
        'Sec-WebSocket-Version': '13, 8',
      })
    if (!this.shouldHandle(req)) return abortServerHandshake(socket, 400)
    let protocols = new Set()
    const header = req.headers['sec-websocket-protocol']
    if (header !== undefined) {
      try {
        protocols = parseProtocols(header)
      } catch {
        return abortOrClientError(this, req, socket, 400, 'Invalid Sec-WebSocket-Protocol header')
      }
    }
    const verify = this.options.verifyClient
    if (verify) {
      const info = {
        origin: req.headers[version === 8 ? 'sec-websocket-origin' : 'origin'],
        secure: !!(req.socket.authorized || req.socket.encrypted),
        req,
      }
      if (verify.length === 2) {
        verify(info, (verified, code, message, headers) => {
          if (!verified) return abortServerHandshake(socket, code || 401, message, headers)
          this.completeUpgrade(key, protocols, req, socket, head, cb)
        })
        return
      }
      if (!verify(info)) return abortServerHandshake(socket, 401)
    }
    this.completeUpgrade(key, protocols, req, socket, head, cb)
  }
  completeUpgrade(key, protocols, req, socket, head, cb) {
    if (!socket.writable) return socket.destroy()
    if (this._state > RUNNING) return abortServerHandshake(socket, 503)
    const headers = ['HTTP/1.1 101 Switching Protocols', 'Upgrade: websocket', 'Connection: Upgrade', `Sec-WebSocket-Accept: ${accept(key)}`]
    const ws = new WebSocket(null, undefined, this.options)
    if (protocols.size > 0) {
      const protocol = this.options.handleProtocols ? this.options.handleProtocols(protocols, req) : protocols.values().next().value
      if (protocol) {
        headers.push(`Sec-WebSocket-Protocol: ${protocol}`)
        ws._protocol = protocol
      }
    }
    this.emit('headers', headers, req)
    socket.write(headers.concat('\r\n').join('\r\n'))
    ws.setSocket(socket, head)
    if (this.clients) {
      this.clients.add(ws)
      ws.on('close', () => {
        this.clients.delete(ws)
        if (this._shouldEmitClose && this.clients.size === 0) process.nextTick(() => this._emitClose())
      })
    }
    cb(ws, req)
  }
}

export function createWebSocketStream() {
  outside('createWebSocketStream')
}

WebSocket.WebSocket = WebSocket
WebSocket.WebSocketServer = WebSocketServer
WebSocket.Server = WebSocketServer
WebSocket.createWebSocketStream = createWebSocketStream

export { WebSocketServer as Server }
export default WebSocket
