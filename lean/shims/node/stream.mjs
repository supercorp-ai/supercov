// node:stream for programs run in Lean: Readable, Writable, Duplex, PassThrough, Transform, with
// Node's event order (data, end, finish, close) on the event loop. Object mode is not modelled.
import { EventEmitter } from './events.mjs'
import { queueMicrotask as tickLater } from 'lean:prim'
import { StringDecoder } from './string_decoder.mjs'

function decode(chunk, encoding) {
  if (encoding === null || typeof chunk === 'string') return chunk
  return chunk.toString(encoding)
}

function toChunk(chunk, encoding) {
  if (typeof chunk === 'string') return Buffer.from(chunk, typeof encoding === 'string' ? encoding : 'utf8')
  return chunk
}

export class Readable extends EventEmitter {
  constructor(options) {
    super()
    this._rbuf = []
    this._rended = false
    this._endEmitted = false
    this._rencoding = null
    this._flushing = false
    this.readableFlowing = null
    this.destroyed = false
    this.readable = true
    this.readableEnded = false
    this._readImpl = options !== undefined && options.read !== undefined ? options.read : undefined
    this._destroyImpl = options !== undefined && options.destroy !== undefined ? options.destroy : undefined
    this._objectMode = options !== undefined && (options.objectMode === true || options.readableObjectMode === true)
  }
  // Readable.from: an iterable's values as chunks, in object mode (a string or bytes is one
  // chunk). Values are pushed as the iterable gives them, not on demand.
  static from(iterable, options) {
    const r = new Readable({ objectMode: true, ...options })
    if (typeof iterable === 'string' || iterable instanceof Uint8Array) {
      r.push(iterable)
      r.push(null)
    } else if (iterable['@@Symbol.asyncIterator'] !== undefined) {
      const pump = async () => {
        try {
          for await (const x of iterable) r.push(x)
          r.push(null)
        } catch (e) {
          r.destroy(e)
        }
      }
      pump()
    } else {
      for (const x of iterable) r.push(x)
      r.push(null)
    }
    return r
  }
  push(chunk, encoding) {
    if (chunk === null) {
      this._rended = true
    } else {
      this._rbuf.push(this._objectMode ? chunk : toChunk(chunk, encoding))
    }
    this._schedule()
    return true
  }
  unshift(chunk) {
    this._rbuf.unshift(chunk)
  }
  _schedule() {
    if (this._flushing) return
    this._flushing = true
    tickLater(() => {
      this._flushing = false
      this._flush()
    })
  }
  _flush() {
    if (this.destroyed) return
    while (this.readableFlowing === true && this._rbuf.length > 0) {
      const chunk = this._rbuf.shift()
      if (this._objectMode) {
        this.emit('data', chunk)
        continue
      }
      // (a character split across chunks waits for its last byte, as Node's decoder holds it)
      const text = this._decode(chunk)
      if (typeof text !== 'string' || text.length > 0) this.emit('data', text)
    }
    if (this._rbuf.length === 0 && this._rended && !this._endEmitted && this.readableFlowing === true) {
      if (this._decoder !== undefined) {
        const rest = this._decoder.end()
        this._decoder = undefined
        if (rest.length > 0) this.emit('data', rest)
      }
      this._endEmitted = true
      this.readableEnded = true
      this.readable = false
      this.emit('end')
      tickLater(() => {
        if (!this.destroyed) {
          this.destroyed = true
          this.emit('close')
        }
      })
    }
    if (this.readableFlowing === true && !this._rended && this._readImpl !== undefined) this._readImpl.call(this, 16384)
  }
  on(name, listener) {
    super.on(name, listener)
    if (name === 'data' && this.readableFlowing !== false) this.resume()
    if (name === 'readable') this._schedule()
    return this
  }
  addListener(name, listener) {
    return this.on(name, listener)
  }
  once(name, listener) {
    super.once(name, listener)
    if (name === 'data' && this.readableFlowing !== false) this.resume()
    return this
  }
  resume() {
    this.readableFlowing = true
    this._schedule()
    return this
  }
  pause() {
    this.readableFlowing = false
    return this
  }
  isPaused() {
    return this.readableFlowing === false
  }
  setEncoding(encoding) {
    this._rencoding = encoding === undefined ? 'utf8' : encoding
    return this
  }
  _decode(chunk) {
    const e = this._rencoding
    if (typeof chunk !== 'string' && (e === 'utf8' || e === 'utf-8')) {
      if (this._decoder === undefined) this._decoder = new StringDecoder('utf8')
      return this._decoder.write(chunk)
    }
    return decode(chunk, e)
  }
  read() {
    if (this._rbuf.length === 0) {
      if (this._rended && !this._endEmitted) {
        this.readableFlowing = true
        this._schedule()
      }
      return null
    }
    const chunks = this._rbuf
    this._rbuf = []
    if (this._objectMode) return chunks[0]
    if (this._rencoding !== null) return chunks.map((c) => this._decode(c)).join('')
    return Buffer.concat(chunks)
  }
  // `for await (const chunk of stream)`: the chunks as they flow, done at 'end'; an 'error'
  // rejects the pending step; leaving early destroys the stream (Node's `return()`). The key is
  // what `Symbol.asyncIterator` stands for: globals.mjs defines it after this module ran.
  ['@@Symbol.asyncIterator']() {
    const chunks = []
    let ended = this._endEmitted
    let failed = null
    let waiting = null
    const settle = () => {
      if (waiting === null) return
      const w = waiting
      if (chunks.length > 0) w.resolve({ value: chunks.shift(), done: false })
      else if (failed !== null) w.reject(failed.error)
      else if (ended) w.resolve({ value: undefined, done: true })
      else return
      waiting = null
    }
    if (!ended) {
      this.on('data', (chunk) => {
        chunks.push(chunk)
        settle()
      })
      this.on('end', () => {
        ended = true
        settle()
      })
      this.on('error', (error) => {
        failed = { error }
        settle()
      })
    }
    const stream = this
    return {
      next() {
        return new Promise((resolve, reject) => {
          waiting = { resolve, reject }
          settle()
        })
      },
      return() {
        stream.destroy()
        return Promise.resolve({ value: undefined, done: true })
      },
      ['@@Symbol.asyncIterator']() {
        return this
      },
    }
  }
  pipe(dest) {
    this.on('data', (chunk) => dest.write(chunk))
    this.on('end', () => dest.end())
    return dest
  }
  unpipe() {
    return this
  }
  destroy(error) {
    if (this.destroyed) return this
    this.destroyed = true
    const finish = () => {
      if (error) this.emit('error', error)
      this.emit('close')
    }
    if (this._destroyImpl !== undefined) this._destroyImpl.call(this, error === undefined ? null : error, () => tickLater(finish))
    else tickLater(finish)
    return this
  }
}

export class Writable extends EventEmitter {
  constructor(options) {
    super()
    this._writeImpl = options !== undefined && options.write !== undefined ? options.write : undefined
    this._finalImpl = options !== undefined && options.final !== undefined ? options.final : undefined
    this.writable = true
    this.writableEnded = false
    this.writableFinished = false
    this.destroyed = false
    this.writableLength = 0
    this.writableNeedDrain = false
    this.writableHighWaterMark = 16384
  }
  _write(chunk, encoding, callback) {
    if (this._writeImpl !== undefined) this._writeImpl.call(this, chunk, encoding, callback)
    else callback()
  }
  write(chunk, encoding, callback) {
    const cb = typeof encoding === 'function' ? encoding : callback
    const enc = typeof encoding === 'string' ? encoding : 'utf8'
    if (this.writableEnded) {
      const error = new Error('write after end')
      error.code = 'ERR_STREAM_WRITE_AFTER_END'
      tickLater(() => {
        if (cb) cb(error)
        this.emit('error', error)
      })
      return false
    }
    this._write(toChunk(chunk, enc), enc, (error) => {
      if (cb) cb(error === undefined ? null : error)
      if (error) this.emit('error', error)
    })
    return true
  }
  cork() {}
  uncork() {}
  setDefaultEncoding() {
    return this
  }
  end(chunk, encoding, callback) {
    const cb = typeof chunk === 'function' ? chunk : typeof encoding === 'function' ? encoding : callback
    // Node writes the last chunk internally: an instance's patched `write` does not see it.
    if (chunk !== undefined && chunk !== null && typeof chunk !== 'function')
      Writable.prototype.write.call(this, chunk, typeof encoding === 'string' ? encoding : undefined)
    if (this.writableEnded) {
      if (cb) tickLater(cb)
      return this
    }
    this.writableEnded = true
    this.writable = false
    const done = () => {
      this.writableFinished = true
      this.emit('finish')
      if (cb) cb()
      tickLater(() => {
        if (!this.destroyed) {
          this.destroyed = true
          this.emit('close')
        }
      })
    }
    if (this._finalImpl !== undefined) this._finalImpl.call(this, () => tickLater(done))
    else tickLater(done)
    return this
  }
  destroy(error) {
    if (this.destroyed) return this
    this.destroyed = true
    this.writable = false
    tickLater(() => {
      if (error) this.emit('error', error)
      this.emit('close')
    })
    return this
  }
}

export class Duplex extends Readable {
  constructor(options) {
    super(options)
    this._writeImpl = options !== undefined && options.write !== undefined ? options.write : undefined
    this._finalImpl = options !== undefined && options.final !== undefined ? options.final : undefined
    this.writable = true
    this.writableEnded = false
    this.writableFinished = false
    this.writableLength = 0
    this.writableNeedDrain = false
    this.writableHighWaterMark = 16384
  }
  _write(chunk, encoding, callback) {
    if (this._writeImpl !== undefined) this._writeImpl.call(this, chunk, encoding, callback)
    else callback()
  }
  write(chunk, encoding, callback) {
    return Writable.prototype.write.call(this, chunk, encoding, callback)
  }
  end(chunk, encoding, callback) {
    return Writable.prototype.end.call(this, chunk, encoding, callback)
  }
  cork() {}
  uncork() {}
  setDefaultEncoding() {
    return this
  }
}

export class Transform extends Duplex {
  constructor(options) {
    super(options)
    this._transformImpl = options !== undefined && options.transform !== undefined ? options.transform : undefined
    this._flushImpl = options !== undefined && options.flush !== undefined ? options.flush : undefined
  }
  _transform(chunk, encoding, callback) {
    if (this._transformImpl !== undefined) this._transformImpl.call(this, chunk, encoding, callback)
    else callback(null, chunk)
  }
  _write(chunk, encoding, callback) {
    this._transform(chunk, encoding, (error, data) => {
      if (data !== undefined && data !== null) this.push(data)
      callback(error)
    })
  }
  end(chunk, encoding, callback) {
    const r = Writable.prototype.end.call(this, chunk, encoding, callback)
    const finish = () => this.push(null)
    if (this._flushImpl !== undefined)
      this._flushImpl.call(this, (error, data) => {
        if (data !== undefined && data !== null) this.push(data)
        finish()
      })
    else finish()
    return r
  }
}

export class PassThrough extends Transform {}

export function finished(stream, callback) {
  let done = false
  const call = (error) => {
    if (done) return
    done = true
    callback(error)
  }
  stream.once('end', () => call())
  stream.once('finish', () => call())
  stream.once('close', () => call())
  stream.once('error', (error) => call(error))
  return () => {}
}

export function pipeline(...streams) {
  const callback = typeof streams[streams.length - 1] === 'function' ? streams.pop() : undefined
  for (let i = 0; i + 1 < streams.length; i++) streams[i].pipe(streams[i + 1])
  if (callback !== undefined) finished(streams[streams.length - 1], callback)
  return streams[streams.length - 1]
}

const Stream = Readable
Stream.Readable = Readable
Stream.Writable = Writable
Stream.Duplex = Duplex
Stream.Transform = Transform
Stream.PassThrough = PassThrough
Stream.pipeline = pipeline
Stream.finished = finished
export { Stream }
export default Stream
