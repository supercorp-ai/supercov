// @hono/node-server's `getRequestListener` for HTTP/1 servers, as `overrideGlobalObjects: false`
// runs it (the global Request and Response stay the platform's): a web Request from Node's
// incoming message, the handler's Response written to the outgoing one. The response path follows
// the package's `responseViaResponseObject` step for step (its content-length from up to three
// non-blocking reads, its default content type, its error answers); HTTP/2 and the package's own
// Response class (`overrideGlobalObjects` left on) are outside.
import { outside } from 'lean:prim'
import { Request, Response, Headers } from '../node/fetch.mjs'
import { ReadableStream } from '../node/web_streams.mjs'
import { AbortController } from '../node/abort.mjs'

const X_ALREADY_SENT = 'x-hono-already-sent'
const defaultContentType = 'text/plain; charset=UTF-8'

class RequestError extends Error {
  constructor(message, options) {
    super(message, options)
    this.name = 'RequestError'
  }
}

const reValidRequestUrl = /^\/[!#$&-;=?-\[\]_a-z~]*$/
const reDotSegment = /\/\.\.?(?:[/?#]|$)/
const reValidHost = /^[a-z0-9._-]+(?::(?:[1-5]\d{3,4}|[6-9]\d{3}))?$/

function validateRequestTarget(target) {
  const backslash = target.indexOf('\\')
  if (backslash !== -1) {
    const query = target.indexOf('?')
    if (query === -1 || backslash < query) throw new RequestError('Backslash in request path')
  }
}

function buildUrl(scheme, host, incomingUrl) {
  const url = `${scheme}://${host}${incomingUrl}`
  if (!reValidHost.test(host)) {
    validateRequestTarget(incomingUrl)
    const urlObj = new URL(url)
    const bare = host.includes(':') ? host.replace(/:\d+$/, '') : host
    if (urlObj.hostname.length !== host.length && urlObj.hostname !== bare.toLowerCase()) throw new RequestError('Invalid host header')
    return urlObj.href
  }
  if (incomingUrl.length === 0) return url + '/'
  if (incomingUrl.charCodeAt(0) !== 47) throw new RequestError('Invalid URL')
  if (!reValidRequestUrl.test(incomingUrl) || reDotSegment.test(incomingUrl)) {
    validateRequestTarget(incomingUrl)
    return new URL(url).href
  }
  return url
}

const KNOWN = ['DELETE', 'GET', 'HEAD', 'OPTIONS', 'PATCH', 'POST', 'PUT', 'QUERY']
const UPPERCASED = ['DELETE', 'GET', 'HEAD', 'OPTIONS', 'POST', 'PUT']

function normalizeIncomingMethod(method) {
  if (typeof method !== 'string' || method.length === 0) return 'GET'
  if (KNOWN.includes(method)) return method
  const upper = method.toUpperCase()
  return UPPERCASED.includes(upper) ? upper : method
}

// The incoming message's headers as web headers (names lower-cased, repeated values joined).
function headersFromIncoming(incoming) {
  const headers = new Headers()
  const raw = incoming.rawHeaders
  if (raw !== undefined && raw.length > 0) {
    for (let i = 0; i + 1 < raw.length; i += 2) headers.append(raw[i], raw[i + 1])
    return headers
  }
  for (const k of Object.keys(incoming.headers)) {
    const v = incoming.headers[k]
    if (Array.isArray(v)) for (const x of v) headers.append(k, x)
    else if (v !== undefined) headers.append(k, v)
  }
  return headers
}

// A request whose body is the incoming message, read only when the handler reads it.
class IncomingRequest extends Request {
  constructor(url, init, incoming) {
    super(url, init)
    this._incoming = incoming
    this._stream = undefined
  }
  get body() {
    if (this.method === 'GET' || this.method === 'HEAD') return null
    if (this._stream === undefined) {
      const incoming = this._incoming
      this._stream = new ReadableStream({
        start(controller) {
          incoming.on('data', (chunk) => controller.enqueue(typeof chunk === 'string' ? Buffer.from(chunk) : chunk))
          incoming.on('end', () => controller.close())
          incoming.on('error', (error) => controller.error(error))
        },
      })
    }
    return this._stream
  }
}

function newRequest(incoming, defaultHostname, abortController) {
  const method = normalizeIncomingMethod(incoming.method)
  const incomingUrl = incoming.url || ''
  let url
  if (incomingUrl[0] !== '/' && (incomingUrl.startsWith('http://') || incomingUrl.startsWith('https://'))) {
    try {
      validateRequestTarget(incomingUrl)
      url = new URL(incomingUrl).href
    } catch (e) {
      throw new RequestError('Invalid absolute URL', { cause: e })
    }
  } else {
    const host = incoming.headers.host || defaultHostname
    if (!host) throw new RequestError('Missing host header')
    const scheme = incoming.socket && incoming.socket.encrypted ? 'https' : 'http'
    try {
      url = buildUrl(scheme, host, incomingUrl)
    } catch (e) {
      if (e instanceof RequestError) throw e
      throw new RequestError('Invalid URL', { cause: e })
    }
  }
  if (method === 'TRACE') outside('a TRACE request through @hono/node-server')
  return new IncomingRequest(url, { method, headers: headersFromIncoming(incoming), signal: abortController.signal }, incoming)
}

function toRequestError(e) {
  return e instanceof RequestError ? e : new RequestError(e.message, { cause: e })
}

async function readWithoutBlocking(readPromise) {
  return Promise.race([readPromise, Promise.resolve().then(() => Promise.resolve(undefined))])
}

function writeFromReadableStreamDefaultReader(reader, writable, currentReadPromise) {
  const cancel = (error) => {
    reader.cancel(error).catch(() => {})
  }
  if (writable.destroyed) {
    cancel()
    return reader.closed
  }
  writable.on('close', cancel)
  writable.on('error', cancel)
  const handleStreamError = (error) => {
    if (error) writable.destroy(error)
  }
  const flow = (result) => {
    try {
      if (result.done) writable.end()
      else if (!writable.write(result.value)) writable.once('drain', onDrain)
      else reader.read().then(flow, handleStreamError)
    } catch (e) {
      handleStreamError(e)
    }
  }
  const onDrain = () => {
    reader.read().then(flow, handleStreamError)
  }
  ;(currentReadPromise !== undefined ? currentReadPromise : reader.read()).then(flow, handleStreamError)
  return reader.closed.finally(() => {
    writable.off('close', cancel)
    writable.off('error', cancel)
  })
}

function buildOutgoingHttpHeaders(headers, contentType) {
  const res = {}
  const h = headers instanceof Headers ? headers : new Headers(headers === null ? undefined : headers)
  const cookies = []
  for (const [k, v] of h.entries()) {
    if (k === 'set-cookie') cookies.push(v)
    else res[k] = v
  }
  if (cookies.length > 0) res['set-cookie'] = cookies
  if (contentType !== undefined && (res['content-type'] === undefined || res['content-type'] === null)) res['content-type'] = contentType
  return res
}

const handleRequestError = () => new Response(null, { status: 400 })
const handleFetchError = (e) =>
  new Response(null, { status: e instanceof Error && (e.name === 'TimeoutError' || e.constructor.name === 'TimeoutError') ? 504 : 500 })

function handleResponseError(e, outgoing) {
  const err = e instanceof Error ? e : new Error('unknown error', { cause: e })
  if (err.code === 'ERR_STREAM_PREMATURE_CLOSE') {
    console.info('The user aborted a request.')
    return
  }
  console.error(e)
  if (!outgoing.headersSent) outgoing.writeHead(500, { 'Content-Type': 'text/plain' })
  outgoing.end(`Error: ${err.message}`)
  outgoing.destroy(err)
}

function flushHeaders(outgoing) {
  if (outgoing.writable !== false) outgoing.flushHeaders()
}

const isPromise = (res) => typeof res.then === 'function'

async function responseViaResponseObject(res, outgoing, options) {
  if (isPromise(res)) {
    if (options.errorHandler) {
      try {
        res = await res
      } catch (err) {
        const errRes = await options.errorHandler(err)
        if (!errRes) return
        res = errRes
      }
    } else res = await res.catch(handleFetchError)
  }
  if (!(res instanceof Response)) outside('a handler answer that is not a Response')
  const record = buildOutgoingHttpHeaders(res.headers, res.body === null ? undefined : defaultContentType)
  if (res.body) {
    const reader = res.body.getReader()
    const values = []
    let done = false
    let currentReadPromise = undefined
    if (record['transfer-encoding'] !== 'chunked') {
      let maxReadCount = 2
      for (let i = 0; i < maxReadCount; i++) {
        if (currentReadPromise === undefined) currentReadPromise = reader.read()
        const chunk = await readWithoutBlocking(currentReadPromise)
        if (!chunk) {
          if (i === 1) {
            await new Promise((resolve) => setTimeout(resolve))
            maxReadCount = 3
            continue
          }
          break
        }
        currentReadPromise = undefined
        if (chunk.value) values.push(chunk.value)
        if (chunk.done) {
          done = true
          break
        }
      }
      if (done && !('content-length' in record)) record['content-length'] = values.reduce((acc, value) => acc + value.length, 0)
    }
    outgoing.writeHead(res.status, record)
    values.forEach((value) => {
      outgoing.write(value)
    })
    if (done) outgoing.end()
    else {
      if (values.length === 0) flushHeaders(outgoing)
      await writeFromReadableStreamDefaultReader(reader, outgoing, currentReadPromise)
    }
  } else if (record[X_ALREADY_SENT]) {
    // the handler answered on the Node response itself
  } else {
    outgoing.writeHead(res.status, record)
    outgoing.end()
  }
}

export function getRequestListener(fetchCallback, options) {
  const opts = options === undefined ? {} : options
  if (opts.overrideGlobalObjects !== false) outside('@hono/node-server replacing the global Request and Response')
  return async (incoming, outgoing) => {
    let res
    let req
    const abortController = new AbortController()
    let closeHandlerAttached = false
    const ensureCloseHandler = () => {
      if (!req || closeHandlerAttached) return
      closeHandlerAttached = true
      outgoing.on('close', () => {
        if (incoming.errored) abortController.abort(incoming.errored.toString())
        else if (!outgoing.writableFinished) abortController.abort('Client connection prematurely closed.')
      })
    }
    try {
      req = newRequest(incoming, opts.hostname, abortController)
      res = fetchCallback(req, { incoming, outgoing })
      ensureCloseHandler()
    } catch (e) {
      if (!res) {
        if (opts.errorHandler) {
          ensureCloseHandler()
          res = await opts.errorHandler(req ? e : toRequestError(e))
          if (!res) return
        } else if (!req) res = handleRequestError()
        else res = handleFetchError(e)
      } else return handleResponseError(e, outgoing)
    }
    try {
      return await responseViaResponseObject(res, outgoing, opts)
    } catch (e) {
      return handleResponseError(e, outgoing)
    }
  }
}

function unsupported(name) {
  return () => outside(`@hono/node-server ${name}`)
}

export const createAdaptorServer = unsupported('createAdaptorServer')
export const serve = unsupported('serve')
export { RequestError }
export default { getRequestListener, createAdaptorServer, serve, RequestError }
