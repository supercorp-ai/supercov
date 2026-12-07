// The in-memory network shared by node:net, node:http and fetch: listening servers by port.
// Every host is the loopback host; a port has at most one listener.
import { post } from 'lean:prim'
import { networkInterfaces } from './os.mjs'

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

// How a connection to `host` reaches `server`, given the address it listens on: 'loopback' (a
// loopback host, from 127.0.0.1 as before), the address it arrives from (one of this machine's
// own interface addresses, the run's snapshot of them), or undefined when the server does not
// listen there. A server on `::` (the default) takes every address, on `0.0.0.0` the IPv4 ones,
// on one address only that one; `localhost` reaches either loopback, as Node tries both.
// A spawned program's open outgoing connection: `close` ends it as the OS does when the program
// exits (its peer sees it go). Returns the release for when it closes on its own.
export function ownConnection(close) {
  const proc = process
  if (proc._child === null || proc._connections === undefined) return () => {}
  proc._connections.add(close)
  return () => proc._connections.delete(close)
}

export function reach(server, host) {
  const unbracket = (h) => (h.startsWith('[') && h.endsWith(']') ? h.slice(1, -1) : h)
  const h = unbracket(String(host)).toLowerCase()
  const bound = server._host === undefined ? '::' : unbracket(String(server._host)).toLowerCase()
  const v4 = /^\d+\.\d+\.\d+\.\d+$/.test(h)
  const loopback = h === 'localhost' || h === '127.0.0.1' || h === '::1'
  const own =
    !loopback &&
    (v4 || h.includes(':')) &&
    Object.values(networkInterfaces())
      .flat()
      .some((a) => a !== undefined && a !== null && !a.internal && a.address.toLowerCase() === h)
  if (own) {
    if (bound === '::') return v4 ? `::ffff:${h}` : h
    if (bound === '0.0.0.0') return v4 ? h : undefined
    return bound === h ? h : undefined
  }
  if (bound === '::' || bound === 'localhost' || h === 'localhost') return 'loopback'
  if (h === '127.0.0.1') return bound === '127.0.0.1' || bound === '0.0.0.0' ? 'loopback' : undefined
  if (h === '::1') return bound === '::1' ? 'loopback' : undefined
  return 'loopback'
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
