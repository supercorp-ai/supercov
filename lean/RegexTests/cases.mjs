// Differential cases: supergateway's own regexes, a feature list, syntax errors, seeded random
// patterns, and regex literals harvested from test262 (when a checkout is given).
import fs from 'node:fs'
import path from 'node:path'
import { createRequire } from 'node:module'
import { units } from './node-ref.mjs'

const here = import.meta.dirname
const U = (s) => units(s)

const generic = ['', 'a', 'abc', 'aaa', 'abcabc', 'ABC', 'aBc', 'b', 'ab', 'aab', 'abab', 'hello world', 'foo bar  baz',
  'x\ny\r\nz', 'line1\nline2\n', '123 456', 'a1b2c3', '  trim  ', 'ǄǅǆDž', 'ſKkK', 'straße STRASSE', 'İıiI', '😀a😀',
  '\ud83d', '\ude00x\ud83d', 'a b', '--no-x', 'key=value', '${HOME}', '$$ $', 'aaaaaaaaaaaaaaaaaaaaab', 'Ωω µΜ', 'éÉ',
  'a.b*c', '_ſK', 'zzz', '0x1F']

const sgInputs = ['', '--port', '--no-cors', '--port=8000', 'port', 'no-cors', 'HOME', 'my_var1', '1abc', 'a-b', 'a b',
  'My Server!', '-lead-', 'trail-', '-', '/sse/', '/', '//x', '/a//b', 'a?b', 'a#b', 'a b', '/mcp///',
  'camelCaseName', 'XMLHttp', 'already lower', 'Streamable HTTP error: Error POSTing to endpoint: x',
  'TypeError: fetch failed', 'FETCH FAILED now', 'MCP error -32000: Error POSTing to endpoint (HTTP 404): x',
  'Error POSTing to endpoint (HTTP 503): y', 'Error POSTing to endpoint (HTTP 400): y', 'Bearer abc.def', 'bearer \t tok en',
  'BEARER', 'Basic x', '[::1]', '::1', '[fe80::1%en0]', '::ffff:127.0.0.1', '127.0.0.1', '127.1.2.3', '128.0.0.1',
  'fe80::1%lo0', 'chrome-extension://abc', 'moz-extension://x', 'safari-web-extension://y', 'https://x',
  'notifications/tools/list_changed', 'notifications/prompts/list_changed', 'notifications/other/list_changed',
  '/users/{id}/posts{?page}', '{+path}', '{#frag}', 'a.b*c+d?e^f$g{h}i(j)k|l[m]n\\o', '/^https:\\/\\/x$/', '/x/',
  'QUJD', 'QUJDRA==', 'QUJDREU=', 'QUJ', 'abc!', ' x', 'x ', 'ok~', 'x-api-key', 'mcp_session_id', '  a   b  ',
  'PID 123 (child process of PID 45)\nPID 7 (child process of PID 123)', 'a\nb\r\nc', 'e1\n\ne2\r\n\r\ne3', '42', '-3.14',
  '1.', 'tool.name-1', 'x'.repeat(129), ' data', 'data:  x', '${env:HOME}', '${X:-def}', '$${X}', '${', '${a:b}', '$$']

const features = `a|abc|a|b|a|ab|(a|ab)(c|bcd)(d*)|a*|a+|a?|a*?|a+?|a??|a{2}|a{2,}|a{1,3}|a{1,3}?|a{0}|(a*)*|(a*)+b|(a|b)*c|(?:a|b)+|^a|a$|^$|^abc$|\\bfoo\\b|\\Bo\\B|\\b|\\B|.|.+|[abc]|[^abc]|[a-z]+|[A-Z0-9_-]+|[\\d\\s]|[\\w-]|[^\\W]|[\\b]|\\d+|\\D|\\w+|\\W|\\s+|\\S+|(a)|b|(a)?b|(a)(b)?|(?<x>a)(?<y>b)?|(?<x>a)|(?<x>b)|\\1(a)|(a)\\1|(a*)\\1|(?<x>.)\\k<x>|(?=a)a|(?!a)\\w|a(?=b)|a(?!b)|(?<=a)b|(?<!a)b|(?<=(\\d+)(\\d+))$|(?<=\\1(a))b|(?<=a(.)?)b|(\\w)(?=(\\w))|\\x41|\\u0041|\\u{41}|\\u{1F600}|\\uD83D\\uDE00|\\uD83D|\\uDE00|\\0|\\07|\\101|\\8|\\18|\\c|\\cJ|[\\cJ]|[\\c1]|[\\c]|\\k|\\/|\\.|\\*|\\t\\n\\v\\f\\r|[\\-]|[a\\-z]|[\\d-z]|[a-\\d]|{|a{|a{1|a{,2}|}|]|(?i:a)b|(?-i:a)b|(?m:^a)|(?s:.)|(?i-s:a.)|(.)(.)(.)(.)(.)(.)(.)(.)(.)(.)(.)|[^]|[]|.*?|((a)|b)+|(z)((a+)?(b+)?(c))*|(a)|\\1b|([^.]*)\\.([^:]*):[T ]+(.*)|\\u212A|k|\\u017F|s|ß|[a-z]|[A-Z]|[^a]|[^\\w]|[\\W]|\\w\\b|[^\\s\\S]|[\\s\\S]|\\u{10000}|[😀]|[^😀]|😀+|.{2}|^.$|[\\uD83D\\uDE00]|[\\uD83D]|(?:)|()|(|)|a**|+|*a|a{2,1}|(?<=a)*|(?=a)*|(?<a>x)(?<a>y)|\\k<z>(?<a>x)|(?<1a>x)|[z-a]|\\p{L}|\\P{Lu}|x(?<n$_>y)\\k<n$_>|\\u{110000}|(?ii:a)|(?-:a)|(?x:a)|(a)\\2|[\\1]|\\00|\\377|\\400|(?<=$)|(?=^)|^*|$+|\\b+|(?:a|)+|(?:|a)+?|(a|\\1)+|(\\2a|b)(c)|(.*?)a(?!(a+)b\\2c)\\2(.*)|(a+)+b|([a-c]*)\\1|(?:a*?)*b|(?:(a)|b)*|(.)\\1+|$|^|\\s*$|^\\s*|\\b\\w|\\B\\w`.split('|').filter((x, i, a) => true)

// patterns that must stay whole (they contain "|"): listed separately
const featuresAlt = ['a|ab', '(a|ab)(c|bcd)(d*)', '(a|b)*c', '(?:a|b)+', '(?<x>a)|(?<x>b)', '(a)|b', '(a)|\\1b', '(|)', '(?:a|)+', '(?:|a)+?', '(a|\\1)+', '(\\2a|b)(c)', '^-|-$', 'x|(y)|(?<n>z)', '/', 'a/b', '[/]', '\\[/', 'a\nb', '\r\u2028\u2029', '[\n]', '\\\n']
const featureFlags = ['', 'g', 'i', 'gu', 'gy', 'ms', 'd', 'giu', 'gs']

const syntax = ['a**', '+', '*a', '?', 'a{2,1}', '(?<=a)*', '(?<a>x)(?<a>y)', '\\k<z>(?<a>x)', '(?<1a>x)', '[z-a]',
  '(?ii:a)', '(?-:a)', '(?x:a)', '(', ')', '(a', 'a)', '[a', '\\', '(?', '(?<', '(?<a', '(?<a>', '{1}', 'a{1}{2}', 'a{1}?{2}',
  '^*', '$+', '\\b+', '\\B{1}', '(?<!a)+', '(?<a>x)|(?<a>y)', '((?<a>x)|(?<a>y))(?<a>z)', '(?<a>x)(?:(?<a>y)|z)']
const syntaxFlags = ['', 'u', 'gg', 'x', 'uv', 'dgimsuy', 'v']

function* supergateway() {
  const rx = JSON.parse(fs.readFileSync(path.join(here, 'supergateway-regexes.json'), 'utf8'))
  for (const [where, p, f] of rx) {
    yield { g: 'supergateway', where, p, f, op: 'new' }
    for (const s of sgInputs) {
      const S = U(s)
      yield { g: 'supergateway', where, p, f, op: 'test', s: S, n: 2 }
      yield { g: 'supergateway', where, p, f, op: 'exec', s: S, n: f.includes('g') ? 3 : 1 }
      yield { g: 'supergateway', where, p, f, op: 'replace', s: S, r: U('[$&|$1|$2]') }
      yield { g: 'supergateway', where, p, f, op: 'replace', s: S, r: U('$1 $2') }
      yield { g: 'supergateway', where, p, f, op: 'replace', s: S, r: U('\\$&') }
      yield { g: 'supergateway', where, p, f, op: 'replace', s: S, r: 0 }
      yield { g: 'supergateway', where, p, f, op: 'split', s: S }
      yield { g: 'supergateway', where, p, f, op: 'match', s: S }
      if (f.includes('g')) yield { g: 'supergateway', where, p, f, op: 'matchAll', s: S }
    }
  }
}

const opsFor = (f) => [
  { op: 'exec', n: f.includes('g') || f.includes('y') ? 3 : 1 },
  { op: 'test' },
  { op: 'replace', r: U('<$&>') },
  { op: 'replace', r: U("$1|$2|$10|$01|$0|$<x>|$<n|$$|$`|$'|$") },
  { op: 'replace', r: 0 },
  { op: 'replaceAll', r: U('[$&]') },
  { op: 'split' },
  { op: 'split', lim: 2 },
  { op: 'match' },
  { op: 'matchAll' },
  { op: 'search' },
]

function* featureCases() {
  const pats = [...new Set([...features, ...featuresAlt])]
  for (const p of pats) for (const f of featureFlags) {
    yield { g: 'features', p, f, op: 'new' }
    for (const s of generic) for (const o of opsFor(f)) yield { g: 'features', p, f, s: U(s), ...o }
  }
  for (const p of syntax) for (const f of syntaxFlags) yield { g: 'syntax', p, f, op: 'new' }
  // lastIndex handling
  for (const p of ['a', '', '.', '\\b', 'a|', '(?:)']) for (const f of ['g', 'y', 'gu', 'yu', '', 'gd'])
    for (const li of [0, 1, 2, 3, 5, 100, -1]) for (const s of ['aXa', '😀a😀', '\ud83dX', ''])
      yield { g: 'lastIndex', p, f, li, s: U(s), op: 'exec', n: 3 }
  for (const f of ['g', 'y', '', 'gy']) for (const li of [0, 2, 7]) for (const s of ['abab', 'a b a'])
    for (const op of ['search', 'match', 'replace', 'split', 'matchAll', 'test'])
      yield { g: 'lastIndex', p: 'a', f, li, s: U(s), op, r: U('x') }
}

// seeded random patterns
function rng(seed) { let x = seed >>> 0; return () => { x ^= x << 13; x >>>= 0; x ^= x >>> 17; x ^= x << 5; x >>>= 0; return x / 4294967296 } }
function* fuzz(count, seed) {
  const r = rng(seed)
  const pick = (a) => a[Math.floor(r() * a.length)]
  let groups = 0
  const atom = (d) => {
    const k = r()
    if (d > 3 || k < 0.45) return pick(['a', 'b', 'A', 'B', '.', '[ab]', '[^a]', '[a-cA]', '\\d', '\\w', '\\s', '\\W', ' ', '1', '\\n', 'ſ', 'k', 'K', '\\u212A', '😀'])
    if (k < 0.6) { groups++; return '(' + seq(d + 1) + ')' }
    if (k < 0.68) { groups++; return '(?<n' + groups + '>' + seq(d + 1) + ')' }
    if (k < 0.75) return '(?:' + seq(d + 1) + ')'
    if (k < 0.8) return pick(['(?=', '(?!', '(?<=', '(?<!']) + seq(d + 1) + ')'
    if (k < 0.85) return pick(['^', '$', '\\b', '\\B'])
    if (k < 0.92 && groups) return '\\' + (1 + Math.floor(r() * groups))
    if (k < 0.95 && groups) return '\\k<n' + (1 + Math.floor(r() * groups)) + '>'
    return pick(r() < 0.15 ? ['(?i:', '(?-i:'] : ['(?m:', '(?s:', '(?-m:', '(?-s:', '(?ms-:']) + seq(d + 1) + ')'
  }
  const quant = () => r() < 0.6 ? '' : pick(['*', '+', '?', '{2}', '{1,2}', '{0,}', '{2,3}']) + (r() < 0.3 ? '?' : '')
  const term = (d) => { const a = atom(d); return /^[\^$]|^\\[bB]$|^\(\?<[=!]/.test(a) ? a : a + quant() }
  const seq = (d) => { let n = 1 + Math.floor(r() * 3), s = ''; for (let i = 0; i < n; i++) s += term(d); return r() < 0.2 ? s + '|' + term(d) : s }
  const flagsSet = ['', 'g', 'i', 'gi', 'm', 'gm', 's', 'u', 'gu', 'iu', 'y', 'gy', 'd', 'gimsu']
  for (let i = 0; i < count; i++) {
    groups = 0
    const p = seq(0)
    const f = pick(flagsSet)
    for (let j = 0; j < 4; j++) {
      let s = ''
      const n = Math.floor(r() * 9)
      for (let k = 0; k < n; k++) s += pick(['a', 'b', 'A', 'B', ' ', '1', '\n', 'ſ', 'k', 'K', 'K', '😀', 'c'])
      yield { g: 'fuzz', p, f, s: U(s), ...pick(opsFor(f)) }
    }
  }
}

function* test262(dir) {
  if (!dir || !fs.existsSync(dir)) return
  const require = createRequire(import.meta.url)
  let ts
  try { ts = require(process.env.TYPESCRIPT ?? 'typescript') } catch { console.error('test262: no typescript module (set TYPESCRIPT)'); return }
  const files = []
  const walk = (d) => { for (const f of fs.readdirSync(d)) { const p = path.join(d, f); if (fs.statSync(p).isDirectory()) { if (!/property-escapes|unicodeSets/.test(p)) walk(p) } else if (p.endsWith('.js')) files.push(p) } }
  walk(dir)
  const seen = new Set()
  for (const file of files) {
    const src = fs.readFileSync(file, 'utf8')
    if (/flags:.*onlyStrict|negative:/.test(src) && /phase: parse/.test(src)) continue
    const sf = ts.createSourceFile(file, src, ts.ScriptTarget.Latest, true)
    const res = [], strs = new Set()
    ;(function v(n) {
      if (n.kind === ts.SyntaxKind.RegularExpressionLiteral) res.push(n.getText())
      if (n.kind === ts.SyntaxKind.StringLiteral && n.text.length <= 60) strs.add(n.text)
      ts.forEachChild(n, v)
    })(sf)
    const inputs = [...strs].slice(0, 6)
    for (const lit of res) {
      const k = lit.lastIndexOf('/')
      const p = lit.slice(1, k), f = lit.slice(k + 1)
      if (!p.isWellFormed() || seen.has(lit)) continue
      seen.add(lit)
      const rel = path.relative(dir, file)
      yield { g: 'test262', where: rel, p, f, op: 'new' }
      for (const s of inputs.length ? inputs : ['']) {
        const S = U(s)
        yield { g: 'test262', where: rel, p, f, op: 'exec', s: S, n: f.includes('g') || f.includes('y') ? 2 : 1 }
        yield { g: 'test262', where: rel, p, f, op: 'replace', s: S, r: U('[$&$1$<a>]') }
        yield { g: 'test262', where: rel, p, f, op: 'split', s: S }
        yield { g: 'test262', where: rel, p, f, op: 'match', s: S }
      }
    }
  }
}

// case-insensitive classes: random ranges over the cased characters, matched against all of them
function* caseRanges(count, seed) {
  const r = rng(seed ^ 0x5bd1e995)
  const cased = []
  for (let c = 0; c <= 0x1ffff; c++) {
    if (c >= 0xd800 && c < 0xe000) continue
    const s = String.fromCodePoint(c)
    if (s.toLowerCase() !== s || s.toUpperCase() !== s) cased.push(c)
  }
  const bmp = cased.filter((c) => c < 0x10000)
  const all = U(String.fromCodePoint(...cased)), allB = U(String.fromCodePoint(...bmp))
  const hex = (c) => '\\u{' + c.toString(16) + '}'
  const hex4 = (c) => '\\u' + c.toString(16).padStart(4, '0')
  for (let i = 0; i < count; i++) {
    const u = r() < 0.5
    const pool = u ? cased : bmp
    let a = pool[Math.floor(r() * pool.length)], b = pool[Math.floor(r() * pool.length)]
    if (r() < 0.7) b = a + Math.floor(r() * 40)
    if (a > b) [a, b] = [b, a]
    const e = u ? hex : hex4
    const neg = r() < 0.3 ? '^' : ''
    const extra = r() < 0.3 ? ['\\w', '\\W', '\\s', '\\d', '_'][Math.floor(r() * 5)] : ''
    yield { g: 'caseRanges', p: '[' + neg + e(a) + '-' + e(b) + extra + ']', f: u ? 'giu' : 'gi', s: u ? all : allB, op: 'match' }
    yield { g: 'caseRanges', p: e(a), f: u ? 'giu' : 'gi', s: u ? all : allB, op: 'match' }
  }
}

export function* allCases({ t262, fuzzCount = 3000, seed = 262 } = {}) {
  let id = 0
  for (const gen of [supergateway(), featureCases(), caseRanges(400, seed), fuzz(fuzzCount, seed), test262(t262)])
    for (const c of gen) yield { id: id++, ...c }
}
