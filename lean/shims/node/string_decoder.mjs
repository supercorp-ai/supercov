// node:string_decoder for programs run in Lean: UTF-8 only. A multi-byte character split across
// writes is held until its last byte arrives; `end` decodes what is left (as U+FFFD).
import { outside } from 'lean:prim'

// How many bytes at the end of `bytes` begin a character whose rest has not arrived.
function incompleteTail(bytes) {
  const n = bytes.length
  for (let back = 1; back <= 3 && back <= n; back++) {
    const b = bytes[n - back]
    if ((b & 0xc0) === 0x80) continue
    const need = b >= 0xf0 && b <= 0xf4 ? 4 : b >= 0xe0 ? 3 : b >= 0xc2 && b < 0xe0 ? 2 : 1
    return need > back ? back : 0
  }
  return 0
}

export class StringDecoder {
  constructor(encoding) {
    const e = encoding === undefined ? 'utf8' : String(encoding).toLowerCase()
    if (e !== 'utf8' && e !== 'utf-8') outside(`StringDecoder for ${encoding}`)
    this.encoding = 'utf8'
    this._held = Buffer.alloc(0)
  }
  write(chunk) {
    if (typeof chunk === 'string') return chunk
    const bytes = this._held.length ? Buffer.concat([this._held, chunk]) : Buffer.from(chunk)
    const tail = incompleteTail(bytes)
    this._held = bytes.subarray(bytes.length - tail)
    return bytes.subarray(0, bytes.length - tail).toString('utf8')
  }
  end(chunk) {
    const text = chunk === undefined ? '' : this.write(chunk)
    const rest = this._held
    this._held = Buffer.alloc(0)
    return rest.length ? text + rest.toString('utf8') : text
  }
}

export default { StringDecoder }
