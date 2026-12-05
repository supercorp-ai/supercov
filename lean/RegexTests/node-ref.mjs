// Runs differential cases in Node and encodes results the way RegexDiff.lean does.
export const units = (s) => Array.from({ length: s.length }, (_, i) => s.charCodeAt(i))
const fromUnits = (a) => String.fromCharCode(...a)

const quote = (s) => JSON.stringify(s)
export function enc(v) {
  if (v === undefined) return '"$U"'
  if (v === null) return 'null'
  if (typeof v === 'boolean' || typeof v === 'number') return String(v)
  if (typeof v === 'string') return quote(v)
  if (v instanceof Error) return '{"throw":' + quote(v.name) + '}'
  if (Array.isArray(v)) {
    const arr = '[' + v.map(enc).join(',') + ']'
    const extra = Object.keys(v).filter((k) => !/^\d+$/.test(k))
    if (!extra.length) return arr
    return '{"a":' + arr + ',"p":{' + extra.map((k) => quote(k) + ':' + enc(v[k])).join(',') + '}}'
  }
  return '{"o":{' + Object.keys(v).map((k) => quote(k) + ':' + enc(v[k])).join(',') + '}}'
}

const fmtArg = (x) =>
  x === undefined ? '<u>' : typeof x === 'string' ? '<s:' + x + '>' : typeof x === 'number' ? '<n:' + x + '>'
    : '<o:' + Object.keys(x).map((k) => k + '=' + fmtArg(x[k])).join(',') + '>'
const callbacks = [(...a) => a.map(fmtArg).join(''), () => undefined, (m) => m.length]

const caught = (f) => { try { return f() } catch (e) { return e } }

export function runCase(c) {
  const s = fromUnits(c.s ?? [])
  let re
  try { re = new RegExp(c.p, c.f) } catch (e) { return enc(e) }
  if (c.li !== undefined) re.lastIndex = c.li
  let out
  switch (c.op) {
    case 'new':
      out = [re.source, re.flags, re.global, re.ignoreCase, re.multiline, re.dotAll, re.unicode, re.sticky, re.hasIndices, re.lastIndex, String(re)]
      break
    case 'exec': case 'test':
      out = []
      for (let k = 0; k < (c.n ?? 1); k++) { out.push(caught(() => re[c.op](s))); out.push(re.lastIndex) }
      break
    case 'replace': case 'replaceAll': {
      const rv = Array.isArray(c.r) ? fromUnits(c.r) : typeof c.r === 'number' ? callbacks[c.r] : undefined
      out = [caught(() => s[c.op](re, rv)), re.lastIndex]
      break
    }
    case 'split':
      out = [caught(() => s.split(re, c.lim ?? undefined)), re.lastIndex]
      break
    case 'matchAll':
      out = [caught(() => [...s.matchAll(re)]), re.lastIndex]
      break
    default:
      out = [caught(() => s[c.op](re)), re.lastIndex]
  }
  return enc(out)
}
