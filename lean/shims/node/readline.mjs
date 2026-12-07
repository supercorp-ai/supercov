// node:readline for programs run in Lean: `createInterface({ input })` splits what the input
// stream yields into lines ('\n', '\r\n' or '\r' ends one) and emits each as 'line', then
// 'close' when the input ends; `for await` over it yields the lines. Bytes are decoded as UTF-8. No terminal, prompt or
// output side is modelled.
import { EventEmitter } from './events.mjs'
import { outside } from 'lean:prim'
import { StringDecoder } from './string_decoder.mjs'

export class Interface extends EventEmitter {
  constructor(options) {
    super()
    const input = options === undefined || options === null ? undefined : options.input
    if (input === undefined || input === null) outside('readline without an input stream')
    if (options.output !== undefined && options.output !== null) outside('readline with an output stream')
    this.input = input
    this.closed = false
    this.terminal = false
    this.line = ''
    this._rest = ''
    this._sawCR = false
    // bytes decoded as a stream: a character split across chunks is held over
    const decoder = new StringDecoder('utf8')
    this._onData = (chunk) => this._feed(typeof chunk === 'string' ? chunk : decoder.write(chunk))
    this._onEnd = () => {
      if (this._rest.length > 0) {
        const last = this._rest
        this._rest = ''
        this.emit('line', last)
      }
      this.close()
    }
    input.on('data', this._onData)
    input.on('end', this._onEnd)
  }
  _feed(text) {
    let s = this._rest + text
    this._rest = ''
    let start = 0
    for (let i = 0; i < s.length; i++) {
      const c = s[i]
      if (c === '\n' && this._sawCR && i === start) {
        // the '\n' of a '\r\n' split across chunks
        this._sawCR = false
        start = i + 1
        continue
      }
      this._sawCR = false
      if (c === '\n' || c === '\r') {
        const line = s.slice(start, i)
        if (c === '\r') {
          if (i + 1 < s.length && s[i + 1] === '\n') i++
          else if (i + 1 === s.length) this._sawCR = true
        }
        start = i + 1
        // (Node goes on through the chunk after `close()`)
        this.emit('line', line)
      }
    }
    this._rest = s.slice(start)
  }
  close() {
    if (this.closed) return
    this.closed = true
    this.input.removeListener('data', this._onData)
    this.input.removeListener('end', this._onEnd)
    this.emit('close')
  }
  pause() {
    this.input.pause()
    this.emit('pause')
    return this
  }
  resume() {
    this.input.resume()
    this.emit('resume')
    return this
  }
  // The lines as they come, done at 'close'.
  ['@@Symbol.asyncIterator']() {
    const lines = []
    let done = this.closed
    let waiting = null
    const settle = () => {
      if (waiting === null) return
      const w = waiting
      if (lines.length > 0) w({ value: lines.shift(), done: false })
      else if (done) w({ value: undefined, done: true })
      else return
      waiting = null
    }
    this.on('line', (line) => {
      lines.push(line)
      settle()
    })
    this.on('close', () => {
      done = true
      settle()
    })
    const rl = this
    return {
      next() {
        return new Promise((resolve) => {
          waiting = resolve
          settle()
        })
      },
      return() {
        rl.close()
        return Promise.resolve({ value: undefined, done: true })
      },
      ['@@Symbol.asyncIterator']() {
        return this
      },
    }
  }
}

export function createInterface(input, output) {
  const options = input !== null && typeof input === 'object' && input.input !== undefined ? input : { input, output }
  return new Interface(options)
}

export default { createInterface, Interface }
