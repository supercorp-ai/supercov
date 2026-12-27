// Functions whose text is code for somewhere else: each names only what is its
// own, in every form Supercov puts a probe into. `check.mjs` calls each as it is
// and made again from its text.
export function branches(a, b = 2, { c = 3, d = a || b } = {}) {
  // a comment of the author's
  let e = 0
  if (a && b) {
    e += 1
  } else if (a || c) return `${a}:${c > 2 ? 'big' : 'small'}`
  for (let i = 0; i < 3; i++) e += i
  for (const k of [1, 2]) { if (k > 1) continue; e++ }
  for (const k in { x: 1, y: 2 }) if (k !== 'x') e += 5
  while (e > 100) e--
  do { e-- } while (e > 50)
  switch (a) {
    case 1: e++
    case 2: { e--; break }
    case 'x': return 'x'
    default: e = d
  }
  return [e, b, c, d]
}
export const picks = (a, b, c) => a && b || c && (a || !b) && c > 2
export const falls = (a, b) => (a ?? b) || null
export const assigns = (a, b) => { const o = { a, b }; o.a ||= 1; o.b &&= 2; o.c ??= 3; o.d = o.e = 4; return o }
export const reaches = (o) => [o?.a, o?.a?.b, o?.f?.(), o?.a?.g?.(1), o?.['a']?.[`b`], o.a?.g(2)]
export const guards = (work) => { let steps = ''; try { steps += work ? 'ok' : (() => { throw new Error('no') })() } catch (e) { steps += e?.message ?? 'none' } finally { steps += '.' } return steps }
export const labels = (n) => { let t = 0; outer: for (let i = 0; i < n; i++) { for (let j = 0; j < n; j++) { if (j === 1) continue outer; if (i === 2) break outer; t += i * j + 1 } } return t }
export const strict = function () { 'use strict'; return this === undefined ? 1 : 2 }
export const markup = (a) => `<${a ? `in${a > 1 ? 'n' : 'm'}` : ''}>`
export const patterns = (s) => /[(){}]/.test(s) ? String(s).replace(/\(/g, '{') : s ? s : ')'
export const nots = (a, b) => !(a && b) || (a || b) && !a
export const sorts = (list) => (Array.isArray(list) ? list : [3, 1, 2]).slice().sort((x, y) => x - y).filter((x) => x > 1).map((x) => x > 2 ? x : -x)
export const spreads = (...rest) => [...rest, ...(rest[0] ? [1] : [])].length
export const created = function () { return new.target ? 1 : 0 }
export const nothing = () => {}
export const empty = function () { /* nothing yet */ }
export const plain = (a) => { const twice = [a, a]; return twice }
export const semicolonless = (a) => {
  let r
  if (a) r = 1
  else r = a || 2
  const q = a
    ? 5
    : 6
  const m = a ?? r
  ;[1, 2].forEach((k) => { r += k })
  for (const v of [1, 2, 3]) if (v > 1) r += v
  return q + r + m
}
export function* counts(n) { for (let i = 0; i < (n > 3 ? 3 : n); i++) yield i; if (n) yield* [n || 0] }
export const voids = (a) => { a ? void 0 : void 1; return void a || (a, 7) }
export const names = (a) => { const f = a || function () {}; const { g = () => 1 } = {}; return [typeof f, g()] }
export class Box {
  #hidden = 1
  other = null
  field = () => this.#hidden || 2
  size = this.other ?? 7
  static made = 0
  static { Box.made = Box.made || 5 }
  constructor(x) { this.x = x || 2 }
  method(y = this.x || 4) { return y ? this.x : y }
  get value() { return this.x > 1 ? this.field() : 0 }
  set value(v) { if (v) this.x = v }
  static make(x) { return new Box(x) }
}
export const methods = {
  shorthand(a, b = a || 1) { return a ? b : -b },
  async later(a) { return await a?.b ?? 'none' },
  *each(list) { for (const x of list || []) yield x },
  get now() { return 1 },
  ['comp' + 'uted'](a) { return a && 1 },
}
export class Deep {
  pick = this.none && this.other ? 1 : 2
  chosen = (this.pick === 2 && this.none) || 'c'
  made = this.none?.g?.(1) ?? 3
  static { Deep.x = Deep.y?.(1); try { Deep.z = Deep.z || 5 } catch { Deep.z = 1 } for (const q of [1]) if (q && Deep.z) Deep.w = q && 2 }
  static later = Deep.x?.f?.() || 'l'
  static keyed = { [this.none?.k?.() ?? 'none']: this.z > 4 ? 1 : 0 }
  static { let o = null; o ||= { a: 1 }; Deep.o = o }
  get all() { return [this.pick, this.chosen, this.made, Deep.z, Deep.w, Deep.later, Deep.keyed, Deep.o, Deep.x] }
}
export const defaults = (o, a = o?.f?.(1), b = o?.a?.g?.(2) ?? 3, c = o ? o.f && a : 4, d = (a === 6 && b) || 7, e = (b, 8), f = o === 'x' || o === 0 ? 'p' : 'q') => [a, b, c, d, e, f]
// Two functions of one text: they tell the same.
export const twins = [(a, b = 1) => a && b ? a : b || 2, (a, b = 1) => a && b ? a : b || 2]
export const wide = (a) => a === 1 && a !== 2 && a !== 3 && a !== 4 && a !== 5 && a !== 6 && a !== 7 && a !== 8 && a !== 9 && a !== 10 && a !== 11 && a !== 12 && a !== 13 && a !== 14 && a !== 15 && a !== 16 && a !== 17 && a !== 18 && a !== 19 && a !== 20 && a !== 21 && a !== 22 && a !== 23 && a !== 24 && a !== 25 && a !== 26 && a !== 27 && a !== 28 && a !== 29 && a !== 30 && a !== 31 && a !== 32 && a !== 33 && a !== 34 && a !== 35 ? 'yes' : 'no'
export const calls = (a) => { const o = { f: (x) => x || 3 }; return [o.f(a), o.f?.(a), o['f']?.(a), (o.g ?? o.f)(a), o?.f(a)?.toString?.()] }
export const nested = (a, b, c) => ((a && b) || c) ?? ((a || b) && (b || (c && a)))
export const named = (a, f = () => a, g = function () {}, k = class {}) => { let h; h ||= () => 1; let i = null; i ??= function () { return 2 }; let j; (j) = function () {}; return [f.name, g.name, k.name, h.name, i.name, h(), i(), typeof j] }
// No line ends with a semicolon.
export const semis = (a) => {
  const x = a
  a || x
  const y = x
  a?.b
  let z = y
  z ||= 4
  const w = z
  a?.f?.()
  const v = w
  a ? x : y
  const u = v
  void (a && x)
  return [x, y, z, w, v, u]
}
export const handlers = (a) => { const kept = []; const app = { on: (name, f) => kept.push(f(a)) }; app.on('request', (request) => request || 1); return kept }
export const arithmetic = (a, b) => [a + b, a - b, a * b, a / b, a % b, a << b, a >> b, a & b, a | b, a < b, a <= b, a > b, a >= b, a === b, !a, -b]
export const words = (s) => { const t = String(s); return [t.trim(), t.toUpperCase(), t.slice(1), t.startsWith('x'), t.replace('a', 'b'), Math.max(t.length, 2), [t, 'z'].some((x) => x === 'z'), [t].every((x) => x), [3, 1].sort().join('-')] }
export const breaks = (n) => { let t = ''; while (true) { t += 'a'; if (t.length > 2 || n === t.length) break } do { t += 'b'; if (n) continue; t += 'c' } while (t.length < 6); for (;;) { t += 'd'; break } for (var i = 0, j = 1; i < 2 && j; i++, j++) t += j; return t }
export const regexes = (s) => { const m = /(\d+)(?:\)|$)/.exec(String(s)); return m ? m[1] : m }
export const later = async (a, b = a || 1) => { for await (const x of [a, b]) if (x) return x; try { await null; return b } finally { a ||= 2 } }
export const comments = (a /* , b */, b = /* two ( */ 2) => { // __ a line's comment ' "
  /* and { a block's */ return a ? /* yes */ b : /* no */ 0 }
export const strings = (a) => a ? "it's" : '"quoted" \\ \'(' + `\`${a || '`'}\${`
