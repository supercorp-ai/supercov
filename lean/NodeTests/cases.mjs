// Differential cases for the Node platform models. Each case is { id, g, steps }, a step being
// ["call", name, args] | ["method", slot, name, args] | ["get", slot, key]; arguments use
// {"$s": code units}, {"$f": double bits}, {"$u": 1} (undefined), {"$slot": i}, {"$o": {...}}.
import fs from 'node:fs'

function rng(seed) { let x = seed >>> 0 || 1; return () => { x ^= x << 13; x >>>= 0; x ^= x >>> 17; x ^= x << 5; x >>>= 0; return x / 4294967296 } }
const f64 = new DataView(new ArrayBuffer(8))
export const F = (x) => { f64.setFloat64(0, x); return { $f: f64.getBigUint64(0).toString(16).padStart(16, '0') } }
export const S = (s) => /[\ud800-\udfff]/.test(s) || /[^\x00-\x7f]/.test(s) ? { $s: Array.from({ length: s.length }, (_, i) => s.charCodeAt(i)) } : s
const U = { $u: 1 }
const slot = (i) => ({ $slot: i })

function* numbers(r, n) {
  const pick = (a) => a[Math.floor(r() * a.length)]
  const ds = [0, -0, 1, -1, 0.1, 0.2, 0.3, 1 / 3, 2 / 3, 123.456, 1e21, 1e20, 999999999999999900000, 1e-6, 1e-7, 1.5e-7, 5e-324,
    2.2250738585072014e-308, 1.7976931348623157e308, 9007199254740993, 2 ** 53, 2 ** 64, 2 ** 70 + 2 ** 20, 123e-20, 1e100,
    0.000001, 4.35, 0.5, 255.5, 1e300 * 10, NaN, Infinity, -Infinity, 1.1, 100, 1234567890123456789, 0.1 + 0.2, Math.PI, Math.E]
  for (let i = 0; i < n; i++) {
    const k = r()
    if (k < 0.4) { const b = new DataView(new ArrayBuffer(8)); b.setUint32(0, Math.floor(r() * 2 ** 32)); b.setUint32(4, Math.floor(r() * 2 ** 32)); ds.push(b.getFloat64(0)) }
    else if (k < 0.6) ds.push(Math.floor(r() * 1e6) / 10 ** Math.floor(r() * 12))
    else if (k < 0.8) ds.push((r() - 0.5) * 10 ** Math.floor(r() * 60 - 30))
    else ds.push(Math.floor((r() - 0.5) * 2 ** Math.floor(r() * 70)))
  }
  for (const x of ds) {
    yield { g: 'number', steps: [['call', 'global:String', [F(x)]]] }
    const radix = pick([2, 3, 5, 7, 8, 10, 11, 16, 20, 32, 36])
    yield { g: 'number', steps: [['call', 'global:Number', [F(x)]], ['method', 0, 'toString', [radix]]] }
    const str = String(x)
    yield { g: 'number', steps: [['call', 'global:Number', [str]], ['call', 'global:parseFloat', [str]]] }
  }
  yield { g: 'number', steps: [['call', 'global:Number', [5]], ['method', 0, 'toString', [1]], ['method', 0, 'toString', [37]], ['method', 0, 'toString', [U]], ['method', 0, 'toString', ['16']]] }
  const strs = ['', ' ', '0', '-0', '+0', '00', '012', '0x1f', '0X1F', '-0x1f', '0x', '0b101', '0B11', '0o17', '0o8', '0b2', '1e3', '1E+3', '1e-3', '.5', '5.', '.', '-.5e-3',
    '+.5', 'e5', '1e', '1e+', 'Infinity', '-Infinity', '+Infinity', 'infinity', 'NaN', '  12  ', '\t\n12\u00a0', '12abc', 'abc', '1_000', '1,5', '12.34.56',
    '123456789012345678901234567890', '0.1000000000000000055511151231257827', '9007199254740993', '9007199254740992.5', '2.2250738585072011e-308',
    '4.9406564584124654e-324', '2.4703282292062327e-324', '2.4703282292062328e-324', '1.7976931348623158e308', '1.7976931348623159e308', '1e400', '-1e400',
    '1e-400', '0x' + 'f'.repeat(20), '0x1fffffffffffff', '0x20000000000001', '0x20000000000003', 'z', 'Z', 'zz', '123z', '\u2028 7', '\ufeff8', '٣',
    '0.' + '0'.repeat(300) + '1', '1' + '0'.repeat(320), '7'.repeat(40)]
  for (let i = 0; i < n / 4; i++) {
    // decimals near halfway points
    const d = String(Math.floor(r() * 1e17)).padStart(17, '1')
    strs.push(d.slice(0, 1) + '.' + d.slice(1) + pick(['', '5', '49999999', '50000001']) + 'e' + Math.floor(r() * 600 - 300))
  }
  for (const s of strs) {
    yield { g: 'number', steps: [['call', 'global:Number', [S(s)]], ['call', 'global:parseFloat', [S(s)]], ['call', 'global:parseInt', [S(s)]]] }
    for (const radix of [0, 2, 8, 10, 16, 36, 7, 37, 1, -1, U, '16', 4294967312]) yield { g: 'number', steps: [['call', 'global:parseInt', [S(s), radix]]] }
  }
}

function randJson(r, d) {
  const pick = (a) => a[Math.floor(r() * a.length)]
  const k = r()
  if (d > 3 || k < 0.4) return pick([0, -0, 1, -1, 1.5, 1e21, 1e-7, 123456789012, 'x', '', 'a"b', 'é\u2028😀', '\ud800', true, false, null, 0.1, -2.5e-10])
  if (k < 0.7) return Array.from({ length: Math.floor(r() * 4) }, () => randJson(r, d + 1))
  const o = {}
  for (let i = 0; i < Math.floor(r() * 4); i++) o[pick(['a', 'b', '1', '0', '10', '2', '__proto__', 'constructor', 'é', '01', '4294967294', '4294967295', '-1', '1.5'])] = randJson(r, d + 1)
  return o
}

function* json(r, n) {
  const docs = ['', ' ', '1', '-0', '-', '01', '1.', '.1', '1e', '1e+', '1E-2', '0.5e1', '"x"', '"\\u00e9\\ud83d\\ude00\\ud800"', '"\\x"', '"a\nb"', '"\\/"', 'true', 'tru',
    'null', 'nul', 'NaN', 'Infinity', '[]', '[1,]', '[,1]', '[1 2]', '{}', '{"a":1,}', '{"a" 1}', '{a:1}', "{'a':1}", '{"a":1,"a":2}', '{"b":1,"1":2,"a":3,"0":4}',
    '{"__proto__":{"x":1}}', ' \t\n\r[ 1 , {"x" : [ ] } ] \n', '[1] x', '"\u2028"', '\u00a0 1', '[' + '1,'.repeat(50) + '1]', '[[[[[[[[[[]]]]]]]]]]',
    '123456789012345678901234567890', '1e400', '-1e400', '1e-400', '0.1', '2.2250738585072011e-308', '[-0.0]', '{"":""}', '"\\u12"', '"\\u12G4"', '{"a":1}}', ']', '}']
  for (let i = 0; i < n; i++) {
    const s = JSON.stringify(randJson(r, 0))
    docs.push(s)
    const cut = Math.floor(r() * s.length)
    if (r() < 0.3) docs.push(s.slice(0, cut) + s.slice(cut + 1))
  }
  for (const d of docs) yield { g: 'json', steps: [['call', 'global:JSON.parse', [S(d)]]] }
}

function* uri(r, n) {
  const pick = (a) => a[Math.floor(r() * a.length)]
  const chars = ['a', 'Z', '0', ' ', '%', '#', '?', '/', ';', ':', '@', '&', '=', '+', '$', ',', '-', '_', '.', '!', '~', '*', "'", '(', ')', 'é', '€', '😀', '\ud800', '\udc00', '\n', '[', ']', '|', '^', '`', '"', '<', '\u0080', '\uffff']
  const strs = []
  for (let i = 0; i < n; i++) strs.push(Array.from({ length: Math.floor(r() * 8) }, () => pick(chars)).join(''))
  for (const s of strs) for (const f of ['encodeURIComponent', 'encodeURI']) yield { g: 'uri', steps: [['call', 'global:' + f, [S(s)]]] }
  const encs = ['%41', '%e9', '%C3%A9', '%c3', '%c3%', '%c3%a', '%c3%28', '%E2%82%AC', '%F0%9F%98%80', '%f0%9f%98', '%ED%A0%80', '%C0%AF', '%3B%2f%23%25%3a', '%2F', '%25', '%', '%zz', 'a%2', '%F4%90%80%80', '%FF', '%80', '%e0%80%80', 'plain', '%2B+', '%3b']
  for (let i = 0; i < n / 2; i++) encs.push(Array.from({ length: Math.floor(r() * 5) }, () => pick(['%41', '%c3%a9', 'x', '%2f', '%', '%e2%82', '%ac', '%F0%9F%98%80', '%23'])).join(''))
  for (const s of encs) for (const f of ['decodeURIComponent', 'decodeURI']) yield { g: 'uri', steps: [['call', 'global:' + f, [S(s)]]] }
}

const ENCS = ['utf8', 'utf-8', 'UTF8', 'latin1', 'binary', 'ascii', 'base64', 'base64url', 'hex', 'ucs2', 'utf16le']
function* buffers(r, n) {
  const pick = (a) => a[Math.floor(r() * a.length)]
  const strs = ['', 'abc', 'é€😀', '\ud800x\udc00', 'QUJD', 'QUJDRA==', 'QU JD$', 'QU-_', 'Q', 'ab', 'abc', '0g12', 'AbCd', 'ÿ\u0100', '\u0000\u007f\u0080']
  for (let i = 0; i < n; i++) strs.push(Array.from({ length: Math.floor(r() * 10) }, () => pick(['a', 'Z', '0', '+', '/', '=', ' ', 'é', '😀', '\ud800', '-', '_', 'f', 'F'])).join(''))
  for (const s of strs) {
    const e = pick(ENCS)
    const steps = [['call', 'global:Buffer.from', [S(s), e]]]
    for (const e2 of ENCS) steps.push(['method', 0, 'toString', [e2]])
    steps.push(['get', 0, 'length'], ['get', 0, '0'], ['get', 0, '1'], ['get', 0, '99'])
    steps.push(['call', 'global:Buffer.byteLength', [S(s), e]], ['call', 'global:Buffer.byteLength', [{ $slot: 0 }]])
    steps.push(['method', 0, 'toString', ['utf8', 1]], ['method', 0, 'toString', ['hex', 1, 3]], ['method', 0, 'toString', ['hex', -5, 100]], ['method', 0, 'toString', [U, 2, 1]])
    steps.push(['method', 0, 'toJSON', []])
    yield { g: 'buffer', steps }
  }
  yield { g: 'buffer', steps: [['call', 'global:Buffer.from', ['x', 'nope']], ['call', 'global:Buffer.from', [[1, 255, 256, -1, 1.5, '7', 'x']]], ['call', 'global:Buffer.alloc', [3]],
    ['call', 'global:Buffer.alloc', [-1]], ['call', 'global:Buffer.concat', [[slot(1), slot(2)]]], ['call', 'global:Buffer.concat', [[slot(1), slot(2)], 4]], ['call', 'global:Buffer.concat', [[slot(1)], 20]],
    ['method', 1, 'equals', [slot(1)]], ['method', 1, 'equals', [slot(2)]], ['method', 1, 'equals', ['x']], ['call', 'global:Buffer.isBuffer', [slot(1)]], ['call', 'global:Buffer.isBuffer', ['x']],
    ['method', 1, 'toString', ['nope']], ['call', 'global:Buffer.concat', [[]]], ['call', 'global:Buffer.from', [slot(1)]]] }
  // text: random bytes through TextDecoder and Buffer#toString
  for (let i = 0; i < n; i++) {
    const bytes = Array.from({ length: Math.floor(r() * 8) }, () => pick([0x41, 0xc3, 0xa9, 0xe2, 0x82, 0xac, 0xf0, 0x9f, 0x98, 0x80, 0xed, 0xa0, 0xef, 0xbb, 0xbf, 0xff, 0xc0, 0x80, 0xf4, 0x90, 0xe0]))
    if (r() < 0.2) bytes.unshift(0xef, 0xbb, 0xbf)
    yield { g: 'text', steps: [['call', 'global:Buffer.from', [bytes]], ['call', 'new:global:TextDecoder', []], ['method', 1, 'decode', [slot(0)]],
      ['call', 'new:global:TextDecoder', ['utf-8', { $o: { fatal: true } }]], ['method', 3, 'decode', [slot(0)]],
      ['call', 'new:global:TextDecoder', ['utf8', { $o: { ignoreBOM: true } }]], ['method', 5, 'decode', [slot(0)]], ['method', 0, 'toString', []],
      ['get', 3, 'fatal'], ['get', 5, 'ignoreBOM'], ['get', 1, 'encoding']] }
  }
  for (const s of strs) yield { g: 'text', steps: [['call', 'new:global:TextEncoder', []], ['method', 0, 'encode', [S(s)]], ['get', 1, 'length'], ['get', 1, '0']] }
}

function* hashes(r, n) {
  const pick = (a) => a[Math.floor(r() * a.length)]
  for (let i = 0; i < n; i++) {
    const algo = pick(['sha256', 'sha1', 'md5', 'SHA256', 'sha512', 'sha384', 'sha3-256'])
    const len = Math.floor(r() * 200)
    const s = Array.from({ length: len }, () => pick(['a', 'b', 'é', '😀', ' ', '\ud800'])).join('')
    const steps = [['call', 'node:crypto#createHash', [algo]], ['method', 0, 'update', [S(s)]]]
    if (r() < 0.5) steps.push(['call', 'global:Buffer.from', [S(s.slice(0, 7))]], ['method', 0, 'update', [slot(2)]])
    if (r() < 0.3) steps.push(['method', 0, 'update', ['QUJD', 'base64']])
    steps.push(['method', 0, 'digest', [pick(['hex', 'base64', 'base64url', 'latin1', U])]], ['method', 0, 'digest', ['hex']], ['method', 0, 'update', ['x']])
    yield { g: 'crypto', steps }
  }
  yield { g: 'crypto', steps: [['call', 'global:Buffer.from', ['abc']], ['call', 'global:Buffer.from', ['abd']], ['call', 'global:Buffer.from', ['ab']],
    ['call', 'node:crypto#timingSafeEqual', [slot(0), slot(0)]], ['call', 'node:crypto#timingSafeEqual', [slot(0), slot(1)]], ['call', 'node:crypto#timingSafeEqual', [slot(0), slot(2)]],
    ['call', 'node:crypto#timingSafeEqual', ['abc', slot(0)]], ['call', 'node:crypto#createHash', ['sha256']], ['method', 7, 'update', [5]]] }
}

function* nets(r, n) {
  const pick = (a) => a[Math.floor(r() * a.length)]
  const ips = ['1.2.3.4', '255.255.255.255', '256.1.1.1', '01.2.3.4', '1.2.3', '1.2.3.4.5', ' 1.2.3.4', '1.2.3.4 ', '0.0.0.0', '::', '::1', '1::', 'fe80::1%eth0', 'fe80::1%',
    '::ffff:1.2.3.4', '::ffff:01.2.3.4', '1:2:3:4:5:6:7:8', '1:2:3:4:5:6:7:8:9', '1:2:3:4:5:6:7::', '1::2::3', 'FE80::ABCD', 'g::1', '12345::1', '1:2:3:4:5:6:1.2.3.4',
    '::1.2.3.4', '1.2.3.04', '', 'localhost', '[::1]', '::ffff:1.2.3', 'a:b:c:d:e:f:1.2.3.4', ':1:2:3:4:5:6:7', '1:2:3:4:5:6:7:', '0:0:0:0:0:0:0:0', '00000::1']
  for (let i = 0; i < n; i++) {
    if (r() < 0.5) ips.push([0, 0, 0, 0].map(() => pick([0, 1, 9, 10, 99, 100, 199, 200, 249, 250, 255, 256, '01', '00'])).join('.'))
    else ips.push(Array.from({ length: 1 + Math.floor(r() * 8) }, () => pick(['', '0', '1', 'ab', 'FFFF', '12345', 'g', '1.2.3.4'])).join(':'))
  }
  for (const s of ips) yield { g: 'net', steps: [['call', 'node:net#isIP', [s]], ['call', 'node:net#isIPv4', [s]], ['call', 'node:net#isIPv6', [s]]] }
  yield { g: 'net', steps: [['call', 'node:net#isIP', [U]], ['call', 'node:net#isIP', [123]], ['call', 'node:net#isIPv4', [null]]] }
  const v4 = () => [0, 0, 0, 0].map(() => pick([0, 1, 2, 10, 127, 192, 255])).join('.')
  const v6 = () => pick(['::1', '::2', 'fe80::1', 'fe80::ffff', '2001:db8::1', '::ffff:' + v4(), '::' + v4(), 'ff::', '::ffff:0:0', '1:2:3:4:5:6:7:8', 'fe80::1%lo0'])
  for (let i = 0; i < n; i++) {
    const steps = [['call', 'new:node:net#BlockList', []]]
    for (let k = 0; k < 1 + Math.floor(r() * 3); k++) {
      const fam = pick(['ipv4', 'ipv6', U, 'IPv6', 'ipv7'])
      const a = () => (fam === 'ipv6' || fam === 'IPv6') ? (r() < 0.9 ? v6() : v4()) : (r() < 0.9 ? v4() : v6())
      const kind = pick(['addAddress', 'addRange', 'addSubnet'])
      if (kind === 'addAddress') steps.push(['method', 0, kind, [a(), fam]])
      else if (kind === 'addRange') steps.push(['method', 0, kind, [a(), a(), fam]])
      else steps.push(['method', 0, kind, [a(), pick([0, 1, 8, 16, 24, 32, 33, 64, 96, 104, 128, 129, -1, 8.5, '8']), fam]])
    }
    steps.push(['get', 0, 'rules'])
    for (let k = 0; k < 6; k++) steps.push(['method', 0, 'check', r() < 0.5 ? [v4()] : [v6(), pick(['ipv6', 'ipv4', 'x'])]])
    yield { g: 'net', steps }
  }
  yield { g: 'net', steps: [['call', 'new:node:net#BlockList', []], ['method', 0, 'addAddress', [5]], ['method', 0, 'check', [U]], ['method', 0, 'check', ['1.2.3.4', 5]],
    ['call', 'node:net#BlockList.isBlockList', [slot(0)]], ['call', 'node:net#BlockList.isBlockList', [{ $o: {} }]]] }
}

const URL_PROPS = ['href', 'origin', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash']
function urlSteps(input, base) {
  const args = base === undefined ? [S(input)] : [S(input), S(base)]
  const steps = [['call', 'new:global:URL', args]]
  for (const p of URL_PROPS) steps.push(['get', 0, p])
  steps.push(['call', 'global:URL.canParse', args], ['call', 'global:URL.parse', args])
  return steps
}

function* urls(r, n, wpt) {
  if (wpt && fs.existsSync(wpt)) {
    for (const t of JSON.parse(fs.readFileSync(wpt, 'utf8'))) {
      if (typeof t === 'string') continue
      yield { g: 'wpt', where: t.input, steps: urlSteps(t.input, t.base ?? undefined) }
    }
  }
  const pick = (a) => a[Math.floor(r() * a.length)]
  const bases = [undefined, 'http://example.com/a/b?c#d', 'file:///C:/x/y', 'about:blank', 'https://u:p@h.test:8080/p/q']
  const parts = ['http:', 'https:', 'file:', 'ws:', 'foo:', 'mailto:', '//', '/', '\\', '?', '#', 'a', 'B', '.', '..', '%2e', '%41', 'é', ' ', '@', ':', '[::1]', '[1:2::3]',
    '127.0.0.1', '0x7f.1', '1.2.3.256', '999999999', 'xn--a', 'EXAMPLE.com', 'user:pass@', '8080', ':80', ':443', ':0', ':65536', '|', 'C:', '^', '{', '<', '`', '"', "'", '&', '=', '+', '\t', '%']
  for (let i = 0; i < n; i++) {
    const s = Array.from({ length: 1 + Math.floor(r() * 8) }, () => pick(parts)).join('')
    yield { g: 'url', steps: urlSteps(s, pick(bases)) }
  }
  // searchParams
  const qs = ['', '?', '?a=1&b=2&a=3', 'a=1&&b', '?x=%20+%2B&y', '=&=x', 'a=é&b=%E9&c=%zz', '?%F0%9F%98%80=😀', 'a+b=c+d']
  for (const qstr of qs) {
    yield { g: 'params', steps: [['call', 'new:global:URL', ['http://h.test/p' + (qstr.startsWith('?') ? '' : '?') + S(qstr)]], ['get', 0, 'searchParams'],
      ['method', 1, 'get', ['a']], ['method', 1, 'getAll', ['a']], ['method', 1, 'has', ['b']], ['method', 1, 'has', ['a', '3']], ['get', 1, 'size'],
      ['method', 1, 'append', ['n w', 'v&é']], ['get', 0, 'href'], ['method', 1, 'set', ['a', 'z']], ['get', 0, 'search'], ['method', 1, 'sort', []], ['method', 1, 'toString', []],
      ['method', 1, 'delete', ['a']], ['method', 1, 'delete', ['b', 'x']], ['get', 0, 'href'], ['method', 1, 'keys', []], ['method', 1, 'values', []], ['method', 1, 'entries', []],
      ['method', 1, 'delete', ['n w']], ['method', 1, 'delete', ['b']], ['get', 0, 'href'], ['get', 0, 'search'], ['call', 'new:global:URLSearchParams', [S(qstr)]],
      ['call', 'new:global:URLSearchParams', [[['a', '1'], ['b', 'é']]]], ['call', 'new:global:URLSearchParams', [{ $o: { x: '1', y: 'two words' } }]],
      ['call', 'new:global:URLSearchParams', [[['a']]]]] }
  }
  yield { g: 'url', steps: [['call', 'global:URL', ['http://x']], ['call', 'global:URL.parse', ['nope']], ['call', 'global:URL.parse', ['/p', 'http://h.test']], ['call', 'new:global:URL', [slot(2)]],
    ['call', 'new:global:URL', ['/q', slot(2)]], ['method', 2, 'toJSON', []], ['call', 'new:global:URL', ['http://ex ample.com']]] }
}

export function* allCases({ seed = 1, n = 400, wpt } = {}) {
  const r = rng(seed)
  let id = 0
  for (const gen of [numbers(r, n), json(r, n), uri(r, n), buffers(r, n), hashes(r, n), nets(r, n), urls(r, n, wpt)])
    for (const c of gen) yield { id: id++, ...c }
}
