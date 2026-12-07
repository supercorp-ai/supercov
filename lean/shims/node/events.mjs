// node:events for programs run in Lean: EventEmitter with Node's listener semantics, `once`.
import { outside } from 'lean:prim'

// Errors an `'error'` event with no listener threw (what a process that dies of one prints says
// so).
export const unhandledErrors = new WeakSet()

export class EventEmitter {
  constructor() {
    this._events = new Map()
    this._maxListeners = 10
  }
  _list(name) {
    if (this._events === undefined) this._events = new Map()
    let list = this._events.get(name)
    if (list === undefined) {
      list = []
      this._events.set(name, list)
    }
    return list
  }
  on(name, listener) {
    if (typeof listener !== 'function') throw new TypeError('The "listener" argument must be of type function')
    if (this._events !== undefined && this._events.has('newListener')) this.emit('newListener', name, listener)
    this._list(name).push({ listener, once: false })
    return this
  }
  addListener(name, listener) {
    return this.on(name, listener)
  }
  prependListener(name, listener) {
    this._list(name).unshift({ listener, once: false })
    return this
  }
  once(name, listener) {
    if (typeof listener !== 'function') throw new TypeError('The "listener" argument must be of type function')
    this._list(name).push({ listener, once: true })
    return this
  }
  prependOnceListener(name, listener) {
    this._list(name).unshift({ listener, once: true })
    return this
  }
  off(name, listener) {
    if (this._events === undefined) return this
    const list = this._events.get(name)
    if (list === undefined) return this
    for (let i = list.length - 1; i >= 0; i--) {
      if (list[i].listener === listener) {
        list.splice(i, 1)
        if (list.length === 0) this._events.delete(name)
        if (this._events.has('removeListener')) this.emit('removeListener', name, listener)
        return this
      }
    }
    return this
  }
  removeListener(name, listener) {
    return this.off(name, listener)
  }
  removeAllListeners(name) {
    if (this._events === undefined) return this
    if (name === undefined) this._events = new Map()
    else this._events.delete(name)
    return this
  }
  emit(name, ...args) {
    const list = this._events === undefined ? undefined : this._events.get(name)
    if (list === undefined || list.length === 0) {
      if (name === 'error') {
        const error = args[0]
        if (error instanceof Error) {
          unhandledErrors.add(error)
          throw error
        }
        const wrapped = new Error('Unhandled error. (' + String(error) + ')')
        wrapped.code = 'ERR_UNHANDLED_ERROR'
        wrapped.context = error
        throw wrapped
      }
      return false
    }
    const snapshot = list.slice()
    for (const entry of snapshot) {
      if (entry.once) {
        const i = list.indexOf(entry)
        if (i >= 0) list.splice(i, 1)
        if (list.length === 0) this._events.delete(name)
      }
      entry.listener.apply(this, args)
    }
    return true
  }
  listeners(name) {
    const list = this._events === undefined ? undefined : this._events.get(name)
    return list === undefined ? [] : list.map((e) => e.listener)
  }
  rawListeners(name) {
    return this.listeners(name)
  }
  listenerCount(name) {
    const list = this._events === undefined ? undefined : this._events.get(name)
    return list === undefined ? 0 : list.length
  }
  eventNames() {
    return this._events === undefined ? [] : Array.from(this._events.keys())
  }
  setMaxListeners(n) {
    this._maxListeners = n
    return this
  }
  getMaxListeners() {
    return this._maxListeners
  }
}

// `once(emitter, name)`: a promise of the arguments of the next `name` event; an `error` event
// first rejects it.
export function once(emitter, name, options) {
  return new Promise((resolve, reject) => {
    const onError = (error) => {
      emitter.off(name, onEvent)
      reject(error)
    }
    const onEvent = (...args) => {
      if (name !== 'error') emitter.off('error', onError)
      resolve(args)
    }
    emitter.once(name, onEvent)
    if (name !== 'error') emitter.once('error', onError)
  })
}

export function setMaxListeners() {}

// `getEventListeners(emitter or EventTarget, name)`: a copy of its listeners. An EventTarget's
// `on<name>` handler is one more listener in Node, which the shim keeps apart: outside.
export function getEventListeners(target, name) {
  if (target instanceof EventEmitter) return target.listeners(name)
  if (target !== null && typeof target === 'object' && target._listeners !== undefined) {
    if (typeof target['on' + name] === 'function') outside(`getEventListeners with an on${name} handler`)
    const list = target._listeners[name]
    return list === undefined ? [] : list.map((l) => l.listener)
  }
  outside('getEventListeners of this kind of object')
}

EventEmitter.EventEmitter = EventEmitter
EventEmitter.once = once
EventEmitter.defaultMaxListeners = 10
export default EventEmitter
