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
    // autoDestroy false: no destroy (and no 'close') after 'end', as an fs.ReadStream with
    // autoClose false (a process's stdin read from a file or /dev/null)
    this._autoDestroy = !(options !== undefined && options.autoDestroy === false)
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
      const c = this._objectMode ? chunk : toChunk(chunk, encoding)
      // Node's addChunk: a flowing stream with nothing buffered hands a chunk pushed from
      // outside `_read` to its 'data' listeners at once
      if (this.readableFlowing === true && this._rbuf.length === 0 && !this._inRead && !this.destroyed && !this._rended && this.listenerCount('data') > 0) {
        if (this._objectMode) this.emit('data', c)
        else {
          const text = this._decode(c)
          if (typeof text !== 'string' || text.length > 0) this.emit('data', text)
        }
        return true
      }
      this._rbuf.push(c)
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
    // (a net socket ends at EOF with nothing buffered even unread: net calls read(0) there)
    if (this._rbuf.length === 0 && this._rended && !this._endEmitted && (this.readableFlowing === true || this._readsAtEof === true)) {
      if (this._decoder !== undefined) {
        const rest = this._decoder.end()
        this._decoder = undefined
        if (rest.length > 0) this.emit('data', rest)
      }
      this._endEmitted = true
      this.readableEnded = true
      this.readable = false
      this.emit('end')
      if (this._autoDestroy) tickLater(() => {
        if (!this.destroyed) {
          this.destroyed = true
          this.emit('close')
        }
      })
    }
    if (this.readableFlowing === true && !this._rended && this._readImpl !== undefined) {
      this._inRead = true
      try {
        this._readImpl.call(this, 16384)
      } finally {
        this._inRead = false
      }
    }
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
    // a Duplex's buffered writes fail
    dropBuffered(this)
    const finish = () => {
      if (error) this.emit('error', error)
      this.emit('close')
    }
    if (this._destroyImpl !== undefined) this._destroyImpl.call(this, error === undefined ? null : error, () => tickLater(finish))
    else tickLater(finish)
    return this
  }
}

// The writable side, as Node's Writable keeps it: one `_write` at a time, later chunks buffered
// until it calls back; `writableLength` counts what is buffered or being written, `write`
// returns whether that is under the high-water mark once the write has started, and 'drain'
// follows once a full buffer empties. `end` finishes once every buffered chunk is written. Corking is not modelled (a
// corked write goes straight on), nor `_writev`.
function initWritable(stream, options) {
  const o = options === undefined || options === null ? {} : options
  stream._writeImpl = o.write !== undefined ? o.write : undefined
  stream._finalImpl = o.final !== undefined ? o.final : undefined
  stream._wObjectMode = o.objectMode === true || o.writableObjectMode === true
  const hwm = o.writableHighWaterMark !== undefined ? o.writableHighWaterMark : o.highWaterMark
  stream.writableHighWaterMark = hwm !== undefined ? hwm : stream._wObjectMode ? 16 : 16384
  stream.writable = true
  stream.writableEnded = false
  stream.writableFinished = false
  stream.writableLength = 0
  stream._wbuf = []
  stream._writing = false
  stream._needDrain = false
  stream._afterTick = null
  stream._endCb = undefined
  stream._finalCalled = false
}

function destroyedError() {
  const error = new Error('Cannot call write after a stream was destroyed')
  error.code = 'ERR_STREAM_DESTROYED'
  return error
}

function writeChunk(stream, chunk, encoding, callback) {
  const cb = typeof encoding === 'function' ? encoding : callback
  const enc = typeof encoding === 'string' ? encoding : 'utf8'
  if (stream.writableEnded) {
    const error = new Error('write after end')
    error.code = 'ERR_STREAM_WRITE_AFTER_END'
    tickLater(() => {
      if (cb) cb(error)
      stream.emit('error', error)
    })
    return false
  }
  if (stream.destroyed) {
    const error = destroyedError()
    if (cb) tickLater(() => cb(error))
    return false
  }
  const data = stream._wObjectMode ? chunk : toChunk(chunk, enc)
  const len = stream._wObjectMode ? 1 : data.length
  stream.writableLength += len
  if (stream._writing) stream._wbuf.push([data, enc, cb, len])
  else doWrite(stream, data, enc, cb, len)
  // measured after the write starts, as Node 24 does: a chunk over the mark that is written
  // synchronously leaves nothing buffered, so `write` returns true
  const ret = stream.writableLength < stream.writableHighWaterMark
  if (!ret) stream._needDrain = true
  return ret && !stream.destroyed
}

function doWrite(stream, data, enc, cb, len) {
  stream._writing = true
  let sync = true
  let called = false
  stream._write(data, enc, (error) => {
    if (called) return
    called = true
    stream._writing = false
    stream.writableLength -= len
    if (error) {
      const fail = () => {
        if (cb) cb(error)
        stream.destroy(error)
      }
      if (sync) tickLater(fail)
      else fail()
      return
    }
    if (stream._wbuf.length > 0 && !stream.destroyed) {
      const [d, e, c, l] = stream._wbuf.shift()
      doWrite(stream, d, e, c, l)
    }
    if (sync) {
      // writes that complete synchronously with the same callback share one later tick
      const info = stream._afterTick
      if (info !== null && info.cb === cb) info.count++
      else {
        const next = { cb, count: 1 }
        stream._afterTick = next
        tickLater(() => {
          if (stream._afterTick === next) stream._afterTick = null
          afterWrite(stream, next.cb, next.count)
        })
      }
    } else afterWrite(stream, cb, 1)
  })
  sync = false
}

function afterWrite(stream, cb, count) {
  if (!stream.writableEnded && !stream.destroyed && stream.writableLength === 0 && stream._needDrain) {
    stream._needDrain = false
    stream.emit('drain')
  }
  for (let i = 0; i < count; i++) if (cb) cb(null)
  finishMaybe(stream)
}

function endWritable(stream, chunk, encoding, callback) {
  const cb = typeof chunk === 'function' ? chunk : typeof encoding === 'function' ? encoding : callback
  // Node writes the last chunk internally: an instance's patched `write` does not see it.
  if (chunk !== undefined && chunk !== null && typeof chunk !== 'function')
    writeChunk(stream, chunk, typeof encoding === 'string' ? encoding : undefined)
  if (stream.writableEnded) {
    if (cb) tickLater(cb)
    return stream
  }
  stream.writableEnded = true
  stream.writable = false
  stream._endCb = cb
  finishMaybe(stream)
  return stream
}

// Once ended with nothing buffered or being written: `_final`, then 'finish' and 'close'.
function finishMaybe(stream) {
  if (!stream.writableEnded || stream._finalCalled || stream._writing || stream._wbuf.length > 0 || stream.destroyed) return
  stream._finalCalled = true
  const cb = stream._endCb
  const done = () => {
    stream.writableFinished = true
    stream.emit('finish')
    if (cb) cb()
    tickLater(() => {
      if (!stream.destroyed) {
        stream.destroyed = true
        stream.emit('close')
      }
    })
  }
  if (stream._finalImpl !== undefined) stream._finalImpl.call(stream, () => tickLater(done))
  else tickLater(done)
}

// A destroyed stream's buffered writes are dropped; their callbacks are never called (Node 24
// calls them only on an error), and a write after it fails with ERR_STREAM_DESTROYED.
function dropBuffered(stream) {
  const buffered = stream._wbuf
  if (buffered === undefined || buffered.length === 0) return
  stream._wbuf = []
  for (const [, , , len] of buffered) stream.writableLength -= len
}

export class Writable extends EventEmitter {
  constructor(options) {
    super()
    initWritable(this, options)
    this.destroyed = false
  }
  get writableNeedDrain() {
    return !this.destroyed && !this.writableEnded && this._needDrain === true
  }
  _write(chunk, encoding, callback) {
    if (this._writeImpl !== undefined) this._writeImpl.call(this, chunk, encoding, callback)
    else callback()
  }
  write(chunk, encoding, callback) {
    return writeChunk(this, chunk, encoding, callback)
  }
  cork() {}
  uncork() {}
  setDefaultEncoding() {
    return this
  }
  end(chunk, encoding, callback) {
    return endWritable(this, chunk, encoding, callback)
  }
  destroy(error) {
    if (this.destroyed) return this
    this.destroyed = true
    this.writable = false
    dropBuffered(this)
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
    initWritable(this, options)
  }
  get writableNeedDrain() {
    return !this.destroyed && !this.writableEnded && this._needDrain === true
  }
  _write(chunk, encoding, callback) {
    if (this._writeImpl !== undefined) this._writeImpl.call(this, chunk, encoding, callback)
    else callback()
  }
  write(chunk, encoding, callback) {
    return writeChunk(this, chunk, encoding, callback)
  }
  end(chunk, encoding, callback) {
    return endWritable(this, chunk, encoding, callback)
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
    if (!this._flushWired) {
      this._flushWired = true
      const own = this._finalImpl
      this._finalImpl = (cb) => {
        const finish = () => {
          this.push(null)
          if (own !== undefined) own.call(this, cb)
          else cb()
        }
        if (this._flushImpl !== undefined)
          this._flushImpl.call(this, (error, data) => {
            if (data !== undefined && data !== null) this.push(data)
            finish()
          })
        else finish()
      }
    }
    return endWritable(this, chunk, encoding, callback)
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
