// The global WebSocket (WHATWG; undici's in Node) for programs run in Lean: a client over the ws
// model's connection, with undici's opening handshake. Modelled: the open, message (text) and
// close events through the `on<event>` handlers, `send` of a string, `close`, `readyState`,
// `protocol` and `url`. Outside the model: error events (a failed connection), binary messages,
// `addEventListener`, and the calls undici answers with a DOMException.
import { WebSocket as Ws } from '../npm/ws.mjs'
import { outside } from 'lean:prim'

export class WebSocket {
  constructor(url, protocols) {
    this.onopen = null
    this.onmessage = null
    this.onerror = null
    this.onclose = null
    this.binaryType = 'blob'
    const list = protocols === undefined ? [] : Array.isArray(protocols) ? protocols : [protocols]
    const ws = new Ws(String(url), list, { _whatwg: true })
    this._ws = ws
    this.url = ws.url
    const fire = (name, event) => {
      const handler = this['on' + name]
      if (typeof handler === 'function') handler.call(this, event)
    }
    ws.on('open', () => fire('open', { type: 'open', target: this }))
    ws.on('message', (data, isBinary) => {
      if (isBinary) outside('a binary message on a global WebSocket')
      fire('message', { type: 'message', target: this, data: data.toString(), origin: new URL(this.url).origin })
    })
    ws.on('error', () => outside('an error event of a global WebSocket'))
    ws.on('close', (code, reason) => {
      fire('close', { type: 'close', target: this, code, reason: reason.toString(), wasClean: code !== 1006 })
    })
  }
  get readyState() {
    return this._ws.readyState
  }
  get protocol() {
    return this._ws.protocol
  }
  get extensions() {
    return ''
  }
  get bufferedAmount() {
    return 0
  }
  send(data) {
    if (typeof data !== 'string') outside('sending data that is not a string on a global WebSocket')
    if (this._ws.readyState === 0) outside('send on a connecting global WebSocket (a DOMException)')
    // a closing or closed socket sends nothing
    if (this._ws.readyState !== 1) return
    this._ws.send(data)
  }
  close(code, reason) {
    if (code !== undefined && code !== 1000 && !(code >= 3000 && code <= 4999))
      outside('close of a global WebSocket with an invalid code (a DOMException)')
    if (this._ws.readyState === 0) outside('close of a connecting global WebSocket')
    if (this._ws.readyState !== 1) return
    this._ws.close(code, reason === undefined ? undefined : String(reason))
  }
  addEventListener() {
    outside('addEventListener on a global WebSocket')
  }
}
WebSocket.CONNECTING = 0
WebSocket.OPEN = 1
WebSocket.CLOSING = 2
WebSocket.CLOSED = 3
