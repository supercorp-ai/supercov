import { TextDecoder } from './text_decoder.mjs'
import { outside } from 'lean:prim'

// The web streams. `ReadableStream` (default streams, one reader at a time, the strategy's
// high-water mark in chunks, 1 by default) follows the WHATWG Streams algorithms: the source's
// `start` runs in the constructor, `pull` runs once start settles and again whenever the queue is
// below the mark or a read is waiting, `cancel` empties it. `WritableStream`, `TransformStream`,
// `TextDecoderStream` and piping are below.

function settle() {
  let resolve, reject
  const promise = new Promise((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

class ReadableStreamDefaultController {
  constructor(stream) {
    this._stream = stream
  }
  get desiredSize() {
    const s = this._stream
    if (s._state === 'errored') return null
    if (s._state === 'closed') return 0
    return s._hwm - s._queue.length
  }
  enqueue(chunk) {
    const s = this._stream
    if (s._closeRequested || s._state !== 'readable') throw new TypeError('Invalid state: Controller is already closed')
    const request = s._reader !== null ? s._reader._requests.shift() : undefined
    if (request !== undefined) request.resolve({ value: chunk, done: false })
    else s._queue.push(chunk)
    s._pullIfNeeded()
  }
  close() {
    const s = this._stream
    if (s._closeRequested || s._state !== 'readable') throw new TypeError('Invalid state: Controller is already closed')
    s._closeRequested = true
    if (s._queue.length === 0) s._close()
  }
  error(e) {
    const s = this._stream
    if (s._state === 'readable') s._error(e)
  }
}

class ReadableStreamDefaultReader {
  constructor(stream) {
    if (stream._reader !== null) throw new TypeError('Invalid state: ReadableStream is locked')
    this._stream = stream
    this._requests = []
    this._closed = settle()
    this._closed.promise.catch(() => {})
    stream._reader = this
    if (stream._state === 'closed') this._closed.resolve(undefined)
    else if (stream._state === 'errored') this._closed.reject(stream._storedError)
  }
  get closed() {
    return this._closed.promise
  }
  read() {
    const s = this._stream
    if (s === null) return Promise.reject(new TypeError('Invalid state: The reader is not attached to a stream'))
    s._disturbed = true
    if (s._state === 'closed') return Promise.resolve({ value: undefined, done: true })
    if (s._state === 'errored') return Promise.reject(s._storedError)
    if (s._queue.length > 0) {
      const value = s._queue.shift()
      if (s._closeRequested && s._queue.length === 0) s._close()
      else s._pullIfNeeded()
      // (Node builds this result with `done` first; a pending read's has `value` first.)
      return Promise.resolve({ done: false, value })
    }
    const request = settle()
    this._requests.push(request)
    s._pullIfNeeded()
    return request.promise
  }
  cancel(reason) {
    if (this._stream === null) return Promise.reject(new TypeError('Invalid state: The reader is not attached to a stream'))
    return this._stream._cancel(reason)
  }
  releaseLock() {
    const s = this._stream
    if (s === null) return
    const error = new TypeError('Invalid state: Releasing reader')
    for (const r of this._requests) r.reject(error)
    this._requests = []
    if (s._state === 'readable') this._closed.reject(error)
    else {
      this._closed = settle()
      this._closed.promise.catch(() => {})
      this._closed.reject(error)
    }
    s._reader = null
    this._stream = null
  }
}

export class ReadableStream {
  constructor(source, strategy) {
    const src = source === undefined || source === null ? {} : source
    this._source = src
    this._queue = []
    this._state = 'readable'
    this._storedError = undefined
    this._closeRequested = false
    this._started = false
    this._pulling = false
    this._pullAgain = false
    this._disturbed = false
    this._reader = null
    // the queuing strategy: a high-water mark counted in chunks (1 unless given; 0 pulls only
    // for a pending read); chunk sizes (`size`) are outside
    const hwm = strategy === undefined || strategy === null ? undefined : strategy.highWaterMark
    if (strategy !== undefined && strategy !== null && strategy.size !== undefined) outside('a ReadableStream strategy with a size function')
    if (hwm !== undefined && !(typeof hwm === 'number' && hwm >= 0)) outside('a ReadableStream high-water mark that is not a non-negative number')
    this._hwm = hwm === undefined ? 1 : hwm
    this._controller = new ReadableStreamDefaultController(this)
    const started = src.start !== undefined ? src.start.call(src, this._controller) : undefined
    Promise.resolve(started).then(
      () => {
        this._started = true
        this._pullIfNeeded()
      },
      (e) => this._controller.error(e),
    )
  }
  get locked() {
    return this._reader !== null
  }
  pipeTo(writable) {
    return pipeStream(this, writable)
  }
  pipeThrough(pair) {
    return pipeThroughStream(this, pair)
  }
  // `for await (const chunk of stream)`: a reader's reads; the stream is released at its end,
  // cancelled when the loop leaves early (`preventCancel` keeps it). The key is what
  // `Symbol.asyncIterator` stands for: globals.mjs defines it after this module ran.
  ['@@Symbol.asyncIterator'](options) {
    const reader = this.getReader()
    const preventCancel = options !== undefined && options !== null && options.preventCancel === true
    return {
      next: () =>
        reader.read().then((r) => {
          if (r.done) reader.releaseLock()
          return r
        }),
      return: (value) => {
        if (reader._stream === null) return Promise.resolve({ value, done: true })
        const cancelled = preventCancel ? Promise.resolve() : reader.cancel(value)
        return cancelled.then(() => {
          reader.releaseLock()
          return { value, done: true }
        })
      },
    }
  }
  values(options) {
    return this['@@Symbol.asyncIterator'](options)
  }
  getReader(options) {
    if (options !== undefined && options !== null && options.mode !== undefined) {
      throw new TypeError('a ReadableStream reader mode other than the default')
    }
    return new ReadableStreamDefaultReader(this)
  }
  cancel(reason) {
    if (this._reader !== null) return Promise.reject(new TypeError('Invalid state: ReadableStream is locked'))
    return this._cancel(reason)
  }
  _shouldPull() {
    if (!this._started || this._closeRequested || this._state !== 'readable') return false
    if (this._reader !== null && this._reader._requests.length > 0) return true
    return this._hwm - this._queue.length > 0
  }
  _pullIfNeeded() {
    if (this._source.pull === undefined || !this._shouldPull()) return
    if (this._pulling) {
      this._pullAgain = true
      return
    }
    this._pulling = true
    let pulled
    try {
      pulled = Promise.resolve(this._source.pull.call(this._source, this._controller))
    } catch (e) {
      pulled = Promise.reject(e)
    }
    pulled.then(
      () => {
        this._pulling = false
        if (this._pullAgain) {
          this._pullAgain = false
          this._pullIfNeeded()
        }
      },
      (e) => this._controller.error(e),
    )
  }
  _close() {
    this._state = 'closed'
    const reader = this._reader
    if (reader === null) return
    for (const r of reader._requests) r.resolve({ value: undefined, done: true })
    reader._requests = []
    reader._closed.resolve(undefined)
  }
  _error(e) {
    this._state = 'errored'
    this._storedError = e
    this._queue = []
    const reader = this._reader
    if (reader === null) return
    for (const r of reader._requests) r.reject(e)
    reader._requests = []
    reader._closed.reject(e)
  }
  _cancel(reason) {
    this._disturbed = true
    if (this._state === 'closed') return Promise.resolve(undefined)
    if (this._state === 'errored') return Promise.reject(this._storedError)
    this._queue = []
    this._close()
    let cancelled
    try {
      cancelled = Promise.resolve(this._source.cancel !== undefined ? this._source.cancel.call(this._source, reason) : undefined)
    } catch (e) {
      cancelled = Promise.reject(e)
    }
    return cancelled.then(() => undefined)
  }
}

// `source.pipeTo(writable)` for any stream with `getReader()`: each chunk read is written, the
// writable closed when the source is done, aborted when it errors (no backpressure: a write is
// awaited before the next read).
export function pipeStream(source, writable) {
  const reader = source.getReader()
  const writer = writable.getWriter()
  const step = () =>
    reader.read().then(
      ({ value, done }) => {
        if (done) return writer.close()
        return writer.write(value).then(step)
      },
      (error) => {
        writer.abort(error)
        throw error
      },
    )
  return step()
}

// `source.pipeThrough({ writable, readable })`.
export function pipeThroughStream(source, pair) {
  pipeStream(source, pair.writable).catch(() => {})
  return pair.readable
}


// The web `WritableStream`: a sink's `start`, `write`, `close` and `abort`, one write at a time,
// one writer.
class WritableStreamDefaultWriter {
  constructor(stream) {
    if (stream._writer !== null) throw new TypeError('Invalid state: WritableStream is locked')
    this._stream = stream
    stream._writer = this
  }
  get ready() {
    return Promise.resolve(undefined)
  }
  get closed() {
    return this._stream._closed.promise
  }
  get desiredSize() {
    return this._stream._state === 'writable' ? 1 : this._stream._state === 'closed' ? 0 : null
  }
  write(chunk) {
    return this._stream._write(chunk)
  }
  close() {
    return this._stream._close()
  }
  abort(reason) {
    return this._stream._abort(reason)
  }
  releaseLock() {
    if (this._stream !== null) this._stream._writer = null
    this._stream = null
  }
}

export class WritableStream {
  constructor(sink) {
    const s = sink === undefined || sink === null ? {} : sink
    this._sink = s
    this._state = 'writable'
    this._storedError = undefined
    this._writer = null
    this._closed = settle()
    this._closed.promise.catch(() => {})
    const stream = this
    this._controller = {
      error(e) {
        if (stream._state === 'writable') stream._fail(e)
      },
      signal: undefined,
    }
    // writes wait for `start` and for each other
    this._chain = Promise.resolve(s.start !== undefined ? s.start.call(s, this._controller) : undefined)
  }
  get locked() {
    return this._writer !== null
  }
  getWriter() {
    return new WritableStreamDefaultWriter(this)
  }
  _fail(e) {
    this._state = 'errored'
    this._storedError = e
    this._closed.reject(e)
  }
  _write(chunk) {
    if (this._state !== 'writable') return Promise.reject(this._state === 'errored' ? this._storedError : new TypeError('Invalid state: WritableStream is closed'))
    const s = this._sink
    const run = () => {
      if (this._state !== 'writable') throw this._storedError
      return s.write !== undefined ? s.write.call(s, chunk, this._controller) : undefined
    }
    const p = this._chain.then(run)
    this._chain = p.then(
      () => undefined,
      (e) => {
        if (this._state === 'writable') this._fail(e)
      },
    )
    return p.then(() => undefined)
  }
  _close() {
    if (this._state !== 'writable') return Promise.reject(new TypeError('Invalid state: WritableStream is closed'))
    this._state = 'closing'
    const s = this._sink
    const p = this._chain.then(() => (s.close !== undefined ? s.close.call(s) : undefined))
    this._chain = p.then(
      () => {
        this._state = 'closed'
        this._closed.resolve(undefined)
      },
      (e) => this._fail(e),
    )
    return this._chain.then(() => {
      if (this._state === 'errored') throw this._storedError
    })
  }
  _abort(reason) {
    if (this._state === 'closed' || this._state === 'errored') return Promise.resolve(undefined)
    this._fail(reason)
    const s = this._sink
    try {
      return Promise.resolve(s.abort !== undefined ? s.abort.call(s, reason) : undefined).then(() => undefined)
    } catch (e) {
      return Promise.reject(e)
    }
  }
  abort(reason) {
    if (this._writer !== null) return Promise.reject(new TypeError('Invalid state: WritableStream is locked'))
    return this._abort(reason)
  }
  close() {
    if (this._writer !== null) return Promise.reject(new TypeError('Invalid state: WritableStream is locked'))
    return this._close()
  }
}

// The web `TransformStream`: a transformer's `start`, `transform` and `flush` between a writable
// side and a readable side (chunks pass unchanged without `transform`).
export class TransformStream {
  constructor(transformer) {
    const t = transformer === undefined || transformer === null ? {} : transformer
    let readableController
    this.readable = new ReadableStream({
      start(c) {
        readableController = c
      },
    })
    const controller = {
      enqueue(chunk) {
        readableController.enqueue(chunk)
      },
      error(e) {
        readableController.error(e)
      },
      terminate() {
        readableController.close()
      },
      get desiredSize() {
        return readableController.desiredSize
      },
    }
    const started = t.start !== undefined ? t.start.call(t, controller) : undefined
    this.writable = new WritableStream({
      start() {
        return started
      },
      write(chunk) {
        if (t.transform !== undefined) return t.transform.call(t, chunk, controller)
        controller.enqueue(chunk)
      },
      close() {
        return Promise.resolve(t.flush !== undefined ? t.flush.call(t, controller) : undefined).then(() => readableController.close())
      },
      abort(reason) {
        readableController.error(reason)
      },
    })
  }
}

// `TextDecoderStream`: bytes in, the text they decode to out (UTF-8, split characters held over).
export class TextDecoderStream extends TransformStream {
  constructor(label, options) {
    const decoder = new TextDecoder(label, options)
    super({
      transform(chunk, controller) {
        const text = decoder.decode(chunk, { stream: true })
        if (text.length > 0) controller.enqueue(text)
      },
      flush(controller) {
        const text = decoder.decode()
        if (text.length > 0) controller.enqueue(text)
      },
    })
    this.encoding = decoder.encoding
    this.fatal = decoder.fatal
    this.ignoreBOM = decoder.ignoreBOM
  }
}
