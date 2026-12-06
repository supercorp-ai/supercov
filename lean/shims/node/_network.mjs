// The in-memory network shared by node:net, node:http and fetch: listening servers by port.
// Every host is the loopback host; a port has at most one listener.
import { post } from 'lean:prim'

const listeners = new Map()
let nextEphemeral = 49152

export function listen(server, port) {
  let p = Number(port) || 0
  if (p === 0) {
    while (listeners.has(nextEphemeral)) nextEphemeral++
    p = nextEphemeral++
  }
  if (listeners.has(p)) {
    const error = new Error(`listen EADDRINUSE: address already in use :::${p}`)
    error.code = 'EADDRINUSE'
    error.errno = -48
    error.syscall = 'listen'
    error.port = p
    throw error
  }
  listeners.set(p, server)
  return p
}

export function unlisten(port) {
  listeners.delete(port)
}

export function lookup(port) {
  return listeners.get(Number(port))
}

// Run `fn` as an I/O event: a macrotask on the event loop.
export function io(fn) {
  post(fn)
}

export function refused(port, host) {
  const error = new Error(`connect ECONNREFUSED ${host}:${port}`)
  error.code = 'ECONNREFUSED'
  error.errno = -61
  error.syscall = 'connect'
  error.address = host
  error.port = port
  return error
}
