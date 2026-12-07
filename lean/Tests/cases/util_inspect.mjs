// util.inspect and util.format of errors, Maps, Sets, accessors, promises, regular expressions,
// Buffers, typed arrays, URLs and BigInts, as Node 24 prints them.
// node: Error.stackTraceLimit = 0
import util, { format, inspect } from 'node:util'
function part0(log) {
  const show = (v) => log.push(inspect(v))
  show(new Error('x'))
  show(new TypeError('fetch failed', { cause: new Error('connect ECONNREFUSED 127.0.0.1:1') }))
  const e = new Error('with code')
  e.code = 'E_X'
  e.status = 503
  show(e)
  show({ err: e, list: [new RangeError('r')] })
  show({ a: { b: { c: e } } })
  show({ a: { b: { c: new Error('no keys') } } })
  const n = new Error('named')
  n.name = 'CustomError'
  show(n)
  const n2 = new Error('m')
  n2.name = 'Thing'
  show(n2)
  show(new Error(''))
  show({ e: new Error('multi\nline'), f: 1 })
}
function part1(log) {
  const show = (v) => log.push(inspect(v))
  const m = new Map([[1, { a: 1 }], ['k', 'v']])
  show(m)
  show(new Map())
  show({ m })
  show({ a: { b: { m } } })
  show(new Set([1, 'a', [2]]))
  show(new Set())
}
function part2(log) {
  const show = (v) => log.push(inspect(v))
  show({ get x() { return 1 }, set y(v) {}, get z() { return 1 }, set z(v) {}, w: 2 })
  show(/a+b/gi)
  const re = /x/g
  re.lastIndex = 3
  show(re)
  show(Promise.resolve(3))
  show(new Promise(() => {}))
  const rj = Promise.reject(new Error('no'))
  rj.catch(() => {})
  show(rj)
}
function part3(log) {
  const show = (v) => log.push(inspect(v))
  show(Buffer.from('hi'))
  show(Buffer.from(''))
  show({ b: Buffer.from('a longer buffer that has more than fifty bytes in it, so it is cut') })
  show(12n)
  show({ n: 5n, list: [1n, 2n] })
}
function part4(log) {
  const show = (v) => log.push(inspect(v))
  const u = new URL('http://u:p@example.com:8080/a/b?x=1&y=2#h')
  show(u)
  show({ u })
  show({ a: { b: { u } } })
  show({ a: { b: { c: { u } } } })
  show(new URL('http://h/?x=1&y=2').searchParams)
  show(new URLSearchParams())
  show({ p: new URLSearchParams('a=1&b=' + 'x'.repeat(90)) })
}
function part5(log) {
  const show = (v) => log.push(inspect(v))
  log.push(format('%s|%s|%s|%s|%s', new URL('http://u:p@example.com:8080/a/b?x=1&y=2#h'), new Map([[1, 2]]), Buffer.from('a'), new Error('s'), 7n))
}
function part6(log) {
  const show = (v) => log.push(inspect(v))
  log.push(format('[gw] error:', new TypeError('fetch failed', { cause: new Error('refused') })))
}
function part7(log) {
  const show = (v) => log.push(inspect(v))
  log.push(format('[gw] Child:', { jsonrpc: '2.0', id: 1, error: { code: -32601, message: 'Method not found' } }))
  log.push(util.format('%O', [new Map([['a', [1, 2]]]), new Set(['x'])]))
}
class Point { constructor(x, y) { this.x = x; this.y = y } }
class Empty {}
class McpError extends Error {
  constructor(code, message) { super(`MCP error ${code}: ${message}`); this.code = code; this.name = 'McpError' }
}
class Unnamed extends Error { constructor(m) { super(m); this.data = [1] } }
class SseError extends Error { constructor(code, m) { super(`SSE error: ${m}`); this.code = code } }
const Anon = class { constructor() { this.a = 1 } }
function part8(log) {
  log.push(inspect(new Point(1, 2)))
  log.push(inspect(new Empty()))
  log.push(inspect({ a: { b: { p: new Point(0, [new Empty()]) } } }))
  log.push(inspect(new McpError(-32000, 'Connection closed')))
  log.push(inspect(new Unnamed('x')))
  log.push(inspect(new SseError(404, 'Not Found')))
  log.push(inspect(new Anon()))
  log.push(format('%s | %O | %o', new Point(3, 4), new Point(5, 6), new Empty()))
  log.push(format('Error:', new McpError(1, 'bad'), new Point(1, 1)))
  log.push(inspect([new Point(1, 2), new Map([[new Empty(), new Point(0, 0)]])]))
}
export function main(log) {
  part0(log)
  part1(log)
  part2(log)
  part3(log)
  part4(log)
  part5(log)
  part6(log)
  part7(log)
  part8(log)
}
