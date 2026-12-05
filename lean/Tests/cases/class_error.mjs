// Classes extending Error.
export function main(log) {
  class RpcError extends Error {
    constructor(code, message, data) {
      super(message)
      this.code = code
      this.data = data
    }
  }
  class NotFound extends RpcError {
    constructor(what) { super(404, what + ' not found') }
  }
  class Plain extends Error {}
  const e = new NotFound('user')
  log.push([e.message, e.code, e.name, e instanceof NotFound, e instanceof RpcError, e instanceof Error])
  const p = new Plain('p')
  log.push([p.message, p instanceof Plain, p instanceof Error, p.name])
  try { throw new RpcError(1, 'boom') } catch (x) { log.push(['caught', x.code, x.message]) }
  return Promise.reject(e).catch((r) => log.push(['rejected with', r.code]))
}
