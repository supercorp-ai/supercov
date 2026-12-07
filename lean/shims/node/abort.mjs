// `AbortController`, `AbortSignal` (with `timeout` and `any`), `DOMException` and a minimal
// `EventTarget`/`Event`/`MessageEvent` for programs run in Lean, as Node's globals behave.
import { defineGlobal, setTimeout as primSetTimeout } from 'lean:prim'

const CODES = { AbortError: 20, TimeoutError: 23, NotSupportedError: 9, InvalidStateError: 11, DataCloneError: 25 }

export class DOMException extends Error {
  constructor(message, name) {
    super(message === undefined ? '' : String(message))
    this.name = name === undefined ? 'Error' : String(name)
    this.code = CODES[this.name] === undefined ? 0 : CODES[this.name]
  }
}

export class Event {
  constructor(type, options) {
    this.type = String(type)
    this.target = null
    this.currentTarget = null
    this.defaultPrevented = false
    this.cancelable = options !== undefined && options.cancelable === true
    this.timeStamp = 0
  }
  preventDefault() {
    if (this.cancelable) this.defaultPrevented = true
  }
  stopPropagation() {}
  stopImmediatePropagation() {}
}

export class MessageEvent extends Event {
  constructor(type, init) {
    super(type, init)
    const i = init === undefined || init === null ? {} : init
    this.data = i.data === undefined ? null : i.data
    this.origin = i.origin === undefined ? '' : String(i.origin)
    this.lastEventId = i.lastEventId === undefined ? '' : String(i.lastEventId)
    this.source = i.source === undefined ? null : i.source
    this.ports = i.ports === undefined ? [] : i.ports
  }
}

export class EventTarget {
  constructor() {
    this._listeners = {}
  }
  addEventListener(type, listener, options) {
    if (listener === null || listener === undefined) return
    const list = this._listeners[type] === undefined ? (this._listeners[type] = []) : this._listeners[type]
    if (list.some((l) => l.listener === listener)) return
    const once = typeof options === 'object' && options !== null && options.once === true
    const signal = typeof options === 'object' && options !== null ? options.signal : undefined
    if (signal !== undefined && signal.aborted) return
    list.push({ listener, once })
    if (signal !== undefined) signal.addEventListener('abort', () => this.removeEventListener(type, listener), { once: true })
  }
  removeEventListener(type, listener) {
    const list = this._listeners[type]
    if (list === undefined) return
    const i = list.findIndex((l) => l.listener === listener)
    if (i >= 0) list.splice(i, 1)
  }
  dispatchEvent(event) {
    event.target = this
    event.currentTarget = this
    // a plain EventTarget has no on<type> handlers (eventsource calls its own onmessage, then
    // dispatches); of the targets modelled only AbortSignal has one, onabort
    const handler = this instanceof AbortSignal && event.type === 'abort' ? this.onabort : undefined
    if (typeof handler === 'function') handler.call(this, event)
    const list = this._listeners[event.type]
    if (list !== undefined) {
      for (const l of list.slice()) {
        if (l.once) this.removeEventListener(event.type, l.listener)
        if (typeof l.listener === 'function') l.listener.call(this, event)
        else l.listener.handleEvent(event)
      }
    }
    return !event.defaultPrevented
  }
}

export class AbortSignal extends EventTarget {
  constructor() {
    super()
    this.aborted = false
    this.reason = undefined
    this.onabort = null
  }
  throwIfAborted() {
    if (this.aborted) throw this.reason
  }
  _abort(reason) {
    if (this.aborted) return
    this.aborted = true
    this.reason = reason === undefined ? new DOMException('This operation was aborted', 'AbortError') : reason
    this.dispatchEvent(new Event('abort'))
  }
  static abort(reason) {
    const s = new AbortSignal()
    s._abort(reason)
    return s
  }
  static timeout(ms) {
    const s = new AbortSignal()
    const timer = primSetTimeout(() => s._abort(new DOMException('The operation was aborted due to timeout', 'TimeoutError')), ms)
    timer.unref()
    return s
  }
  static any(signals) {
    const s = new AbortSignal()
    for (const signal of signals) {
      if (signal.aborted) {
        s._abort(signal.reason)
        return s
      }
    }
    for (const signal of signals) signal.addEventListener('abort', () => s._abort(signal.reason), { once: true })
    return s
  }
}

export class AbortController {
  constructor() {
    this.signal = new AbortSignal()
  }
  abort(reason) {
    this.signal._abort(reason)
  }
}

defineGlobal('DOMException', DOMException)
defineGlobal('Event', Event)
defineGlobal('MessageEvent', MessageEvent)
defineGlobal('EventTarget', EventTarget)
defineGlobal('AbortSignal', AbortSignal)
defineGlobal('AbortController', AbortController)
