// node:tls for programs run in Lean: the in-memory network has no TLS, so no socket is a
// `TLSSocket`; connecting or serving TLS is outside the model.
import { Socket } from './net.mjs'
import { outside } from 'lean:prim'

export class TLSSocket extends Socket {}

export function connect() {
  outside('tls.connect')
}

export function createServer() {
  outside('tls.createServer')
}

export default { TLSSocket, connect, createServer }
