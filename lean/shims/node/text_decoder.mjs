// `TextDecoder` for programs run in Lean: UTF-8, with `stream: true` keeping an incomplete
// trailing sequence for the next call, a leading byte-order mark dropped (unless `ignoreBOM`),
// as WHATWG decoding does. Malformed bytes become U+FFFD (Buffer decoding), or with `fatal` a
// TypeError, as Node's decoder throws.
import { defineGlobal, outside } from 'lean:prim'

function bytesOf(input) {
  if (input === undefined) return Buffer.alloc(0)
  if (input instanceof Uint8Array) return Buffer.from(input)
  if (input instanceof ArrayBuffer) return Buffer.from(input)
  outside('TextDecoder.decode of this input')
}

// Where an incomplete UTF-8 sequence at the end of `buf` starts (`buf.length` when none does).
function completeUpTo(buf) {
  const n = buf.length
  for (let i = n - 1; i >= 0 && i >= n - 4; i--) {
    const b = buf[i]
    if ((b & 0xc0) === 0x80) continue
    if (b >= 0xc0) {
      const need = b >= 0xf0 ? 4 : b >= 0xe0 ? 3 : 2
      return n - i < need ? i : n
    }
    return n
  }
  return n
}

// Whether `buf[0..end)` is well-formed UTF-8 (no overlong forms, surrogates or code points past
// U+10FFFF; a sequence cut off at `end` is malformed).
function wellFormed(buf, end) {
  let i = 0
  while (i < end) {
    const b = buf[i]
    if (b < 0x80) {
      i++
      continue
    }
    let need, lo, hi
    if (b >= 0xc2 && b <= 0xdf) {
      need = 1
      lo = 0x80
      hi = 0xbf
    } else if (b >= 0xe0 && b <= 0xef) {
      need = 2
      lo = b === 0xe0 ? 0xa0 : 0x80
      hi = b === 0xed ? 0x9f : 0xbf
    } else if (b >= 0xf0 && b <= 0xf4) {
      need = 3
      lo = b === 0xf0 ? 0x90 : 0x80
      hi = b === 0xf4 ? 0x8f : 0xbf
    } else return false
    if (i + need >= end) return false
    if (buf[i + 1] < lo || buf[i + 1] > hi) return false
    for (let j = 2; j <= need; j++) if (buf[i + j] < 0x80 || buf[i + j] > 0xbf) return false
    i += need + 1
  }
  return true
}

function invalidData() {
  const error = new TypeError('The encoded data was not valid for encoding utf-8')
  error.code = 'ERR_ENCODING_INVALID_ENCODED_DATA'
  return error
}

export class TextDecoder {
  constructor(label, options) {
    const l = label === undefined ? 'utf-8' : String(label).trim().toLowerCase()
    if (l !== 'utf-8' && l !== 'utf8' && l !== 'unicode-1-1-utf-8') outside(`TextDecoder for ${label}`)
    this.encoding = 'utf-8'
    this.fatal = options !== undefined && options.fatal === true
    this.ignoreBOM = options !== undefined && options.ignoreBOM === true
    this._pending = Buffer.alloc(0)
    this._started = false
  }
  decode(input, options) {
    const stream = options !== undefined && options !== null && options.stream === true
    let buf = bytesOf(input)
    if (this._pending.length > 0) buf = Buffer.concat([this._pending, buf])
    let cut = stream ? completeUpTo(buf) : buf.length
    this._pending = cut < buf.length ? buf.subarray(cut) : Buffer.alloc(0)
    if (this.fatal && !wellFormed(buf, cut)) {
      this._pending = Buffer.alloc(0)
      this._started = false
      throw invalidData()
    }
    let text = buf.subarray(0, cut).toString('utf8')
    if (!this._started && text.length > 0) {
      this._started = true
      if (!this.ignoreBOM && text.charCodeAt(0) === 0xfeff) text = text.slice(1)
    }
    if (!stream) this._started = false
    return text
  }
}

defineGlobal('TextDecoder', TextDecoder)
