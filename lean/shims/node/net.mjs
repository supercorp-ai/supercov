// node:net for programs run in Lean: servers listening on the in-memory network, and sockets as
// pairs of Duplex streams.
import { EventEmitter } from './events.mjs'
import { Duplex } from './stream.mjs'
import { listen, unlisten, lookup, reach, io, refused, ownConnection } from './_network.mjs'
import { queueMicrotask as tickLater, hold, release, outside } from 'lean:prim'
import * as model from 'lean:model/net'
import { networkInterfaces, platform } from './os.mjs'

// An IPv4 address that is not one of this machine's (the run's snapshot of its interfaces) and
// not the wildcard: listening on it fails, as the OS refuses to bind it.
function unavailable(host, port) {
  if (!/^\d+\.\d+\.\d+\.\d+$/.test(host) || host === '0.0.0.0') return undefined
  for (const addresses of Object.values(networkInterfaces()))
    for (const a of addresses) if (a.address === host) return undefined
  const errno = { darwin: -49, linux: -99 }[platform()]
  if (errno === undefined) outside(`listen on an unavailable address on ${platform()}`)
  // Node names the port only when one was asked for
  const error = new Error(`listen EADDRNOTAVAIL: address not available ${host}${port === 0 ? '' : ':' + port}`)
  error.code = 'EADDRNOTAVAIL'
  error.errno = errno
  error.syscall = 'listen'
  error.address = host
  if (port !== 0) error.port = port
  return error
}

export class Socket extends Duplex {
  constructor(options) {
    super(options)
    this.peer = null
    this._readsAtEof = true
    this.remoteAddress = '127.0.0.1'
    this.remotePort = 50000
    this.remoteFamily = 'IPv4'
    this.localAddress = '127.0.0.1'
    this.localPort = 0
    this.connecting = false
    this.pending = false
    this.bytesWritten = 0
    this.bytesRead = 0
    this.timeout = 0
  }
  _write(chunk, encoding, callback) {
    const peer = this.peer
    this.bytesWritten += chunk.length
    if (peer !== null) io(() => peer.push(chunk))
    callback()
  }
  end(chunk, encoding, callback) {
    const r = super.end(chunk, encoding, callback)
    const peer = this.peer
    if (peer !== null) io(() => peer.push(null))
    return r
  }
  destroy(error) {
    const peer = this.peer
    if (!this.destroyed && peer !== null && !peer.destroyed) io(() => peer.push(null))
    return super.destroy(error)
  }
  setTimeout(ms, callback) {
    this.timeout = ms
    if (callback) this.once('timeout', callback)
    return this
  }
  setNoDelay() {
    return this
  }
  setKeepAlive() {
    return this
  }
  ref() {
    return this
  }
  unref() {
    return this
  }
  address() {
    return { address: this.localAddress, family: 'IPv4', port: this.localPort }
  }
  resetAndDestroy() {
    return this.destroy()
  }
}

export class Server extends EventEmitter {
  constructor(options, listener) {
    super()
    if (typeof options === 'function') listener = options
    if (listener !== undefined) this.on('connection', listener)
    this.listening = false
    this._port = null
    this._host = '::'
    this._connections = new Set()
  }
  listen(...args) {
    let port = 0
    let host
    let callback
    for (const a of args) {
      if (typeof a === 'function') callback = a
      else if (typeof a === 'number' || (typeof a === 'string' && /^\d+$/.test(a))) port = Number(a)
      else if (typeof a === 'string') host = a
      else if (a !== null && typeof a === 'object') {
        if (a.port !== undefined) port = Number(a.port)
        if (a.host !== undefined) host = a.host
      }
    }
    if (callback !== undefined) this.once('listening', callback)
    const notAvailable = host === undefined ? undefined : unavailable(host, port)
    if (notAvailable !== undefined) {
      tickLater(() => this.emit('error', notAvailable))
      return this
    }
    try {
      this._port = listen(this, port)
    } catch (error) {
      tickLater(() => this.emit('error', error))
      return this
    }
    this._host = host === undefined ? '::' : host
    this.listening = true
    // A spawned program's listening server keeps its process (and its unref'd timers) running.
    const proc = process
    if (proc._child !== null) {
      this._hold = hold()
      this._holder = proc
      proc._servers.push(this)
    }
    tickLater(() => this.emit('listening'))
    return this
  }
  address() {
    if (!this.listening) return null
    const v4 = this._host === '127.0.0.1' || this._host === '0.0.0.0' || this._host === 'localhost'
    return { address: this._host === 'localhost' ? '127.0.0.1' : this._host, family: v4 ? 'IPv4' : 'IPv6', port: this._port }
  }
  close(callback) {
    if (!this.listening) {
      const error = new Error('Server is not running.')
      error.code = 'ERR_SERVER_NOT_RUNNING'
      if (callback) tickLater(() => callback(error))
      return this
    }
    unlisten(this._port)
    this.listening = false
    if (this._hold !== undefined) {
      release(this._hold)
      this._hold = undefined
      const servers = this._holder._servers
      servers.splice(servers.indexOf(this), 1)
    }
    if (callback) this.once('close', callback)
    this._maybeClosed()
    return this
  }
  _maybeClosed() {
    if (!this.listening && this._connections.size === 0 && !this._closeEmitted) {
      this._closeEmitted = true
      tickLater(() => this.emit('close'))
    }
  }
  getConnections(callback) {
    callback(null, this._connections.size)
  }
  ref() {
    return this
  }
  unref() {
    return this
  }
  // A client connected: the server's end of the socket.
  // `from`: how the connection arrives (`reach`)
  _accept(clientSocket, from) {
    const serverSocket = new Socket()
    if (from !== undefined && from !== 'loopback') {
      // a connection from this machine to its own address: both ends have that address
      serverSocket.remoteAddress = from
      serverSocket.remoteFamily = from.includes(':') ? 'IPv6' : 'IPv4'
      serverSocket.localAddress = from
    }
    serverSocket.peer = clientSocket
    clientSocket.peer = serverSocket
    serverSocket.localPort = this._port
    this._connections.add(serverSocket)
    serverSocket.on('close', () => {
      this._connections.delete(serverSocket)
      this._maybeClosed()
    })
    this.emit('connection', serverSocket)
    return serverSocket
  }
}

export function createServer(options, listener) {
  return new Server(options, listener)
}

export function connect(...args) {
  let port
  let host = 'localhost'
  let callback
  for (const a of args) {
    if (typeof a === 'function') callback = a
    else if (typeof a === 'number') port = a
    else if (typeof a === 'string') {
      if (port === undefined && /^\d+$/.test(a)) port = Number(a)
      else host = a
    } else if (a !== null && typeof a === 'object') {
      if (a.port !== undefined) port = Number(a.port)
      if (a.host !== undefined) host = a.host
    }
  }
  const socket = new Socket()
  socket.connecting = true
  socket.remotePort = port
  const release = ownConnection(() => {
    const peer = socket.peer
    if (peer !== null && !peer.destroyed) io(() => peer.push(null))
  })
  socket.once('close', release)
  if (callback !== undefined) socket.once('connect', callback)
  io(() => {
    const server = lookup(port)
    socket.connecting = false
    const from = server instanceof Server ? reach(server, host) : undefined
    if (from === undefined) {
      socket.destroy(refused(port, host === 'localhost' ? '::1' : host))
      return
    }
    server._accept(socket, from)
    socket.emit('connect')
    socket.emit('ready')
  })
  return socket
}

export const createConnection = connect

// Address parsing and BlockList are the Lean models' (JsLean.Node).
export const isIP = (input) => model.isIP(input)
export const isIPv4 = (input) => model.isIPv4(input)
export const isIPv6 = (input) => model.isIPv6(input)
export const BlockList = model.BlockList

export default { Server, Socket, createServer, connect, createConnection, isIP, isIPv4, isIPv6, BlockList }
