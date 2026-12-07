// `in` on errors: own properties (cause, errors, a code), Error.prototype's name and message,
// V8's own stack, a subclass's members, and names nothing defines.
export function main(log) {
  const plain = new Error('x')
  const caused = new Error('y', { cause: plain })
  class E extends TypeError { get detail() { return 1 } }
  const sub = new E('z')
  sub.code = 'E1'
  const keys = ['cause', 'errors', 'name', 'message', 'stack', 'code', 'detail', 'other']
  for (const e of [plain, caused, sub]) log.push(keys.map((k) => k in e))
}
