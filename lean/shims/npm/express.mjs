// express 4 for programs run in Lean: the app as a request handler over node:http, its router
// (middleware, routes by method and path, error handlers by arity, the automatic OPTIONS
// answer), the request and response helpers a server uses (`status`, `set`, `type`, `send`,
// `json`, `sendStatus`, `get`, `path`, `query`), `express.json()` (body-parser's JSON parser),
// and finalhandler's answers. Bodies, headers and ETags are what express 4.22 writes. Outside
// the model: path patterns beyond literals and `:params`, conditional GETs, compressed bodies,
// and nested query strings.
import { createServer, STATUS_CODES } from 'node:http'
import { createHash } from 'node:crypto'
import { outside } from 'lean:prim'

// ## Media types

function parseType(value) {
  const parts = String(value).split(';')
  const params = {}
  for (const p of parts.slice(1)) {
    const i = p.indexOf('=')
    if (i < 0) continue
    let v = p.slice(i + 1).trim()
    if (v.startsWith('"') && v.endsWith('"')) v = v.slice(1, -1)
    params[p.slice(0, i).trim().toLowerCase()] = v
  }
  return { type: parts[0].trim().toLowerCase(), params }
}

function formatType(type, params) {
  let out = type
  for (const k of Object.keys(params).sort()) {
    const v = params[k]
    out += '; ' + k + '=' + (/^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(v) ? v : '"' + v.replace(/(["\\])/g, '\\$1') + '"')
  }
  return out
}

// content-type: `parse` (of a string, or a request's or response's header) and `format`, with
// its validation.
const TOKEN = /^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/
const TYPE = /^[!#$%&'*+.^_`|~0-9A-Za-z-]+\/[!#$%&'*+.^_`|~0-9A-Za-z-]+$/

export function parseContentType(input) {
  if (!input) throw new TypeError('argument string is required')
  const header =
    typeof input === 'object'
      ? typeof input.getHeader === 'function'
        ? input.getHeader('content-type')
        : input.headers === undefined
          ? undefined
          : input.headers['content-type']
      : input
  if (typeof header !== 'string') throw new TypeError('argument string is required to be a string')
  const semi = header.indexOf(';')
  const type = (semi !== -1 ? header.slice(0, semi) : header).trim()
  if (!TYPE.test(type)) throw new TypeError('invalid media type')
  const parameters = {}
  if (semi !== -1) {
    for (const raw of header.slice(semi + 1).split(';')) {
      const part = raw.trim()
      if (part === '') throw new TypeError('invalid parameter format')
      const eq = part.indexOf('=')
      if (eq <= 0) throw new TypeError('invalid parameter format')
      const key = part.slice(0, eq).trim().toLowerCase()
      let value = part.slice(eq + 1).trim()
      if (!TOKEN.test(key)) throw new TypeError('invalid parameter format')
      if (value.startsWith('"') && value.endsWith('"') && value.length >= 2) value = value.slice(1, -1).replace(/\\([\u000b\u0020-\u00ff])/g, '$1')
      else if (!TOKEN.test(value)) throw new TypeError('invalid parameter format')
      parameters[key] = value
    }
  }
  return { type: type.toLowerCase(), parameters }
}

export function formatContentType(obj) {
  if (!obj || typeof obj !== 'object') throw new TypeError('argument obj is required')
  if (!obj.type || !TYPE.test(obj.type)) throw new TypeError('invalid type')
  return formatType(obj.type, obj.parameters === undefined ? {} : obj.parameters)
}

function setCharset(type, charset) {
  const parsed = parseType(type)
  parsed.params.charset = charset
  return formatType(parsed.type, parsed.params)
}

const MIME = {
  html: 'text/html',
  json: 'application/json',
  txt: 'text/plain',
  text: 'text/plain',
  bin: 'application/octet-stream',
  js: 'application/javascript',
  css: 'text/css',
  xml: 'application/xml',
}

function lookupType(type) {
  if (type.indexOf('/') !== -1) return type
  const ext = type.replace(/^.*[./]/, '').toLowerCase()
  const t = MIME[ext]
  if (t === undefined) outside(`express: the media type of ${type}`)
  return t
}

// mime 1.x: text types and JSON/JavaScript are UTF-8.
function defaultCharset(type) {
  return /^text\/|^application\/(javascript|json)/.test(type) ? 'utf-8' : undefined
}

// ## Errors (http-errors)

function httpError(status, message, props) {
  const error = message instanceof Error ? message : new Error(message)
  if (!(message instanceof Error) || (error.status === undefined && error.statusCode === undefined)) {
    error.status = status
    error.statusCode = status
  }
  if (error.expose === undefined) error.expose = error.status < 500
  if (props !== undefined) for (const k of Object.keys(props)) error[k] = props[k]
  return error
}

// ## ETags (etag, weak)

function etagOf(body) {
  const buf = typeof body === 'string' ? Buffer.from(body, 'utf8') : body
  if (buf.length === 0) return 'W/"0-2jmj7l5rSw0yVb/vlWAYkK/YBwk"'
  const hash = createHash('sha1').update(buf).digest('base64').substring(0, 27)
  return 'W/"' + buf.length.toString(16) + '-' + hash + '"'
}

// ## Vary

function varyFields(header) {
  return String(header)
    .split(',')
    .map((s) => s.trim())
    .filter((s) => s !== '')
}

function vary(res, field) {
  const old = res.getHeader('Vary')
  const header = old === undefined ? '' : Array.isArray(old) ? old.join(', ') : String(old)
  const fields = varyFields(field)
  if (fields.includes('*')) {
    res.setHeader('Vary', '*')
    return
  }
  const seen = varyFields(header.toLowerCase())
  if (seen.includes('*')) return
  let value = header
  for (const f of fields) {
    const lower = f.toLowerCase()
    if (!seen.includes(lower)) {
      seen.push(lower)
      value = value ? value + ', ' + f : f
    }
  }
  if (value) res.setHeader('Vary', value)
}

// ## Request and response helpers

function pathnameOf(url) {
  const q = url.indexOf('?')
  return q < 0 ? url : url.slice(0, q)
}

function queryOf(url) {
  const q = url.indexOf('?')
  const out = {}
  if (q < 0) return out
  // qs: `+` is a space, each part percent-decoded (kept as written when malformed).
  const decode = (t) => {
    const u = t.replace(/\+/g, ' ')
    try {
      return decodeURIComponent(u)
    } catch {
      return u
    }
  }
  for (const part of url.slice(q + 1).split('&')) {
    if (part === '') continue
    const eq = part.indexOf('=')
    const k = decode(eq < 0 ? part : part.slice(0, eq))
    const v = eq < 0 ? '' : decode(part.slice(eq + 1))
    if (k.includes('[') || k.includes('.')) outside('express: a nested query string')
    if (k in out) out[k] = [].concat(out[k], v)
    else out[k] = v
  }
  return out
}

function headerValue(field, val) {
  let value = Array.isArray(val) ? val.map(String) : String(val)
  if (field.toLowerCase() === 'content-type') {
    if (Array.isArray(value)) throw new TypeError('Content-Type cannot be set to an Array')
    if (!/;\s*charset\s*=/.test(value)) {
      const charset = defaultCharset(value.split(';')[0])
      if (charset !== undefined) value += '; charset=' + charset
    }
  }
  return value
}

function fresh(req) {
  const h = req.headers
  if (h['if-none-match'] === undefined && h['if-modified-since'] === undefined) return false
  outside('express: a conditional request')
}

function decorate(app, req, res, next) {
  if (app.settings['x-powered-by']) res.setHeader('X-Powered-By', 'Express')
  req.res = res
  res.req = req
  req.next = next
  req.app = app
  res.app = app
  if (res.locals === undefined) res.locals = {}
  if (req.originalUrl === undefined) req.originalUrl = req.url
  if (req.baseUrl === undefined) req.baseUrl = ''
  if (req.query === undefined) req.query = queryOf(req.url)
  if (req._expressHelpers === true) return
  req._expressHelpers = true
  defineGetter(req, 'path', () => pathnameOf(req.url))
  defineGetter(req, 'ip', () => req.socket.remoteAddress)
  defineGetter(req, 'hostname', () => {
    const host = req.headers.host
    if (host === undefined) return undefined
    const i = host.startsWith('[') ? host.indexOf(']') + 1 : 0
    const c = host.indexOf(':', i)
    return c < 0 ? host : host.slice(0, c)
  })
  defineGetter(req, 'protocol', () => 'http')
  defineGetter(req, 'secure', () => false)
  defineGetter(req, 'xhr', () => String(req.headers['x-requested-with'] || '').toLowerCase() === 'xmlhttprequest')
  defineGetter(req, 'fresh', () => {
    if (req.method !== 'GET' && req.method !== 'HEAD') return false
    const s = res.statusCode
    return ((s >= 200 && s < 300) || s === 304) && fresh(req)
  })
  req.get = req.header = (name) => {
    const lc = String(name).toLowerCase()
    if (lc === 'referer' || lc === 'referrer') return req.headers.referrer || req.headers.referer
    return req.headers[lc]
  }
  req.is = (type) => {
    const ct = req.headers['content-type']
    if (ct === undefined) return null
    const actual = parseType(ct).type
    return actual === lookupType(type) ? actual : false
  }

  res.status = (code) => {
    res.statusCode = code
    return res
  }
  res.set = res.header = (field, val) => {
    if (typeof field === 'object' && val === undefined) {
      for (const k of Object.keys(field)) res.set(k, field[k])
      return res
    }
    res.setHeader(field, headerValue(field, val))
    return res
  }
  res.get = (field) => res.getHeader(field)
  res.type = res.contentType = (type) => res.set('Content-Type', lookupType(type))
  res.append = (field, val) => {
    const prev = res.getHeader(field)
    const value = prev === undefined ? val : [].concat(prev, val)
    return res.set(field, value)
  }
  res.location = (url) => res.set('Location', url)
  res.send = (body) => {
    let chunk = body
    let encoding
    switch (typeof chunk) {
      case 'string':
        if (!res.get('Content-Type')) res.type('html')
        break
      case 'boolean':
      case 'number':
      case 'object':
        if (chunk === null) chunk = ''
        else if (chunk instanceof Uint8Array) {
          if (!res.get('Content-Type')) res.type('bin')
        } else return res.json(chunk)
        break
    }
    if (typeof chunk === 'string') {
      encoding = 'utf8'
      const type = res.get('Content-Type')
      if (typeof type === 'string') res.set('Content-Type', setCharset(type, 'utf-8'))
    }
    const generateETag = !res.get('ETag') && app.settings.etag !== false
    let len
    if (chunk !== undefined) {
      if (chunk instanceof Uint8Array) len = chunk.length
      else len = Buffer.byteLength(chunk, encoding)
      res.set('Content-Length', len)
    }
    if (generateETag && len !== undefined) res.set('ETag', etagOf(chunk))
    if (req.fresh) res.statusCode = 304
    if (res.statusCode === 204 || res.statusCode === 304) {
      res.removeHeader('Content-Type')
      res.removeHeader('Content-Length')
      res.removeHeader('Transfer-Encoding')
      chunk = ''
    }
    if (res.statusCode === 205) {
      res.set('Content-Length', '0')
      res.removeHeader('Transfer-Encoding')
      chunk = ''
    }
    if (req.method === 'HEAD') res.end()
    else res.end(chunk, encoding)
    return res
  }
  res.json = (obj) => {
    const body = JSON.stringify(obj)
    if (!res.get('Content-Type')) res.set('Content-Type', 'application/json')
    return res.send(body)
  }
  res.sendStatus = (code) => {
    const body = STATUS_CODES[code] || String(code)
    res.statusCode = code
    res.type('txt')
    return res.send(body)
  }
  res.redirect = () => outside('express: res.redirect')
  res.sendFile = () => outside('express: res.sendFile')
  res.render = () => outside('express: res.render')
}

function defineGetter(o, k, get) {
  Object.defineProperty(o, k, { get, enumerable: true, configurable: true })
}

// ## finalhandler

function escapeHtml(s) {
  return String(s)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

function htmlDocument(message) {
  const body = escapeHtml(message).replace(/\n/g, '<br>').replace(/\x20{2}/g, ' &nbsp;')
  return (
    '<!DOCTYPE html>\n<html lang="en">\n<head>\n<meta charset="utf-8">\n<title>Error</title>\n</head>\n<body>\n<pre>' +
    body +
    '</pre>\n</body>\n</html>\n'
  )
}

function finalHandler(app, req, res) {
  return (err) => {
    let status
    let msg
    let headers
    if (err === 'route' || err === 'router') err = undefined
    if (err) {
      status = err.status !== undefined ? err.status : err.statusCode
      if (typeof status !== 'number' || status < 400 || status > 599) status = 500
      if (err.headers !== undefined && status >= 400) headers = err.headers
      if (app.settings.env !== 'test') console.error(err.stack || String(err))
      msg = app.settings.env === 'production' ? STATUS_CODES[status] || String(status) : outside('express: the development error page (a stack trace)')
    } else {
      status = 404
      msg = 'Cannot ' + req.method + ' ' + encodeURI(pathnameOf(req.originalUrl || req.url)).replace(/%25([0-9A-Fa-f]{2})/g, '%$1')
    }
    if (res.headersSent) {
      req.socket.destroy()
      return
    }
    const write = () => {
      const body = htmlDocument(msg)
      res.statusCode = status
      res.statusMessage = STATUS_CODES[status]
      res.removeHeader('Content-Encoding')
      res.removeHeader('Content-Language')
      res.removeHeader('Content-Range')
      if (headers !== undefined) for (const k of Object.keys(headers)) res.setHeader(k, headers[k])
      res.setHeader('Content-Security-Policy', "default-src 'none'")
      res.setHeader('X-Content-Type-Options', 'nosniff')
      res.setHeader('Content-Type', 'text/html; charset=utf-8')
      res.setHeader('Content-Length', Buffer.byteLength(body, 'utf8'))
      if (req.method === 'HEAD') res.end()
      else res.end(body, 'utf8')
    }
    if (req.complete && (req.readableEnded || req._rbuf.length === 0)) write()
    else {
      req.on('end', write)
      req.resume()
    }
  }
}

// ## Router

// A path pattern (path-to-regexp 0.1): literal segments and `:name` parameters, matched without
// regard to case or a trailing slash; `end: false` matches a prefix ending at a segment.
function compile(path, end) {
  if (typeof path !== 'string') outside('express: a path that is not a string')
  if (/[*?()+]/.test(path)) outside(`express: the path pattern ${path}`)
  const keys = []
  let src = ''
  for (const part of path.split('/')) {
    if (part === '') continue
    src += '\\/'
    if (part.startsWith(':')) {
      keys.push(part.slice(1))
      src += '([^\\/]+?)'
    } else src += part.replace(/[.\\^$|[\]{}]/g, '\\$&')
  }
  const re = new RegExp('^' + src + (end ? '\\/?$' : '\\/?(?=\\/|$)'), 'i')
  return { keys, re, slash: src === '' && !end }
}

function decodeParam(v) {
  try {
    return decodeURIComponent(v)
  } catch (e) {
    e.message = "Failed to decode param '" + v + "'"
    e.status = e.statusCode = 400
    throw e
  }
}

function matchLayer(layer, path) {
  if (layer.pattern.slash) return { path: '', params: {} }
  const m = layer.pattern.re.exec(path)
  if (m === null) return undefined
  const params = {}
  layer.pattern.keys.forEach((k, i) => {
    if (m[i + 1] !== undefined) params[k] = decodeParam(m[i + 1])
  })
  return { path: m[0], params }
}

function flatten(args) {
  const out = []
  for (const a of args) {
    if (Array.isArray(a)) out.push(...flatten(a))
    else out.push(a)
  }
  return out
}

function callLayer(fn, err, req, res, next) {
  try {
    if (err !== undefined) {
      if (fn.length !== 4) return next(err)
      fn(err, req, res, next)
    } else {
      if (fn.length > 3) return next()
      fn(req, res, next)
    }
  } catch (e) {
    next(e)
  }
}

class Route {
  constructor(path) {
    this.path = path
    this.stack = []
    this.methods = {}
  }
  _handlesMethod(method) {
    if (this.methods._all) return true
    let name = method.toLowerCase()
    if (name === 'head' && !this.methods.head) name = 'get'
    return this.methods[name] === true
  }
  _options() {
    const methods = Object.keys(this.methods)
    if (this.methods.get && !this.methods.head) methods.push('head')
    return methods.map((m) => m.toUpperCase())
  }
  dispatch(req, res, done) {
    let idx = 0
    const stack = this.stack
    let method = req.method.toLowerCase()
    if (method === 'head' && !this.methods.head) method = 'get'
    req.route = this
    const next = (err) => {
      if (err === 'route') return done()
      if (err === 'router') return done(err)
      const layer = stack[idx++]
      if (layer === undefined) return done(err)
      if (layer.method !== undefined && layer.method !== method) return next(err)
      callLayer(layer.fn, err, req, res, next)
    }
    next()
  }
}

function makeRouter() {
  const stack = []
  const router = {
    stack,
    use(path, fns) {
      for (const fn of fns) {
        if (typeof fn !== 'function') throw new TypeError('Router.use() requires a middleware function but got a ' + typeof fn)
        stack.push({ pattern: compile(path, false), route: undefined, fn })
      }
    },
    route(path) {
      const route = new Route(path)
      stack.push({ pattern: compile(path, true), route, fn: undefined })
      return route
    },
    handle(req, res, out) {
      let idx = 0
      const options = []
      const parentUrl = req.baseUrl || ''
      const done = (err) => {
        req.baseUrl = parentUrl
        if (err === undefined && req.method === 'OPTIONS' && options.length > 0) {
          const body = options.join(',')
          res.set('Allow', body)
          res.send(body)
          return
        }
        out(err)
      }
      let removed = ''
      let slashAdded = false
      const next = (err) => {
        const layerError = err === 'route' ? undefined : err
        if (slashAdded) {
          req.url = req.url.slice(1)
          slashAdded = false
        }
        if (removed.length !== 0) {
          req.baseUrl = parentUrl
          req.url = removed + req.url
          removed = ''
        }
        if (layerError === 'router') return done()
        const path = pathnameOf(req.url)
        while (idx < stack.length) {
          const layer = stack[idx++]
          let match
          try {
            match = matchLayer(layer, path)
          } catch (e) {
            return next(e)
          }
          if (match === undefined) continue
          if (layer.route !== undefined) {
            if (layerError !== undefined) continue
            const method = req.method
            if (!layer.route._handlesMethod(method)) {
              if (method === 'OPTIONS')
                for (const m of layer.route._options()) if (!options.includes(m)) options.push(m)
              continue
            }
            req.params = match.params
            layer.route.dispatch(req, res, next)
            return
          }
          req.params = match.params
          const prefix = match.path
          if (prefix.length !== 0 && !layer.pattern.slash) {
            removed = prefix
            req.url = req.url.slice(prefix.length)
            if (!req.url.startsWith('/')) {
              req.url = '/' + req.url
              slashAdded = true
            }
            req.baseUrl = parentUrl + (removed.endsWith('/') ? removed.slice(0, -1) : removed)
          }
          callLayer(layer.fn, layerError, req, res, next)
          return
        }
        done(layerError)
      }
      next()
    },
  }
  return router
}

const VERBS = ['get', 'post', 'put', 'delete', 'patch', 'options', 'head']

export default function express() {
  const router = makeRouter()
  const app = (req, res, next) => app.handle(req, res, next)
  app.settings = {
    'x-powered-by': true,
    etag: 'weak',
    env: process.env.NODE_ENV || 'development',
    'query parser': 'extended',
    'subdomain offset': 2,
    'trust proxy': false,
  }
  app.locals = { settings: app.settings }
  app.mountpath = '/'
  app._router = router
  app.set = (name, value) => {
    if (value === undefined) return app.settings[name]
    app.settings[name] = value
    return app
  }
  app.enable = (name) => app.set(name, true)
  app.disable = (name) => app.set(name, false)
  app.enabled = (name) => Boolean(app.settings[name])
  app.disabled = (name) => !app.settings[name]
  app.use = (...args) => {
    let path = '/'
    let fns = args
    if (typeof args[0] === 'string') {
      path = args[0]
      fns = args.slice(1)
    }
    fns = flatten(fns)
    if (fns.length === 0) throw new TypeError('app.use() requires a middleware function')
    router.use(path, fns)
    return app
  }
  app.route = (path) => router.route(path)
  for (const verb of VERBS) {
    app[verb] = (path, ...handlers) => {
      if (verb === 'get' && handlers.length === 0) return app.set(path)
      const route = router.route(path)
      for (const fn of flatten(handlers)) {
        if (typeof fn !== 'function') throw new Error(`Route.${verb}() requires a callback function but got a ${typeof fn}`)
        route.methods[verb] = true
        route.stack.push({ method: verb, fn })
      }
      return app
    }
  }
  app.all = (path, ...handlers) => {
    const route = router.route(path)
    for (const fn of flatten(handlers)) {
      route.methods._all = true
      route.stack.push({ method: undefined, fn })
    }
    return app
  }
  app.handle = (req, res, callback) => {
    const done = callback !== undefined ? callback : finalHandler(app, req, res)
    const saved = { req: req.app, res: res.app }
    decorate(app, req, res, done)
    router.handle(req, res, (err) => {
      if (saved.req !== undefined) {
        req.app = saved.req
        res.app = saved.res
      }
      done(err)
    })
  }
  app.listen = (...args) => {
    const server = createServer(app)
    return server.listen(...args)
  }
  return app
}

// ## express.json (body-parser)

function bytes(limit) {
  if (typeof limit === 'number') return limit
  const m = /^((?:\d+)?\.?\d+) *(b|kb|mb|gb|tb|pb)?$/i.exec(String(limit).trim())
  if (m === null) outside(`express.json: the limit ${limit}`)
  const unit = (m[2] || 'b').toLowerCase()
  const scale = { b: 1, kb: 1024, mb: 1024 * 1024, gb: 1024 * 1024 * 1024 }[unit]
  return Math.floor(parseFloat(m[1]) * scale)
}

function hasBody(req) {
  return req.headers['transfer-encoding'] !== undefined || !isNaN(req.headers['content-length'])
}

// raw-body: a stream's bytes up to `limit` (and exactly its declared length, when given), as a
// string in `encoding` or a Buffer. Errors carry raw-body's statuses and types.
export function getRawBody(stream, options, callback) {
  const o = typeof options === 'string' || options === true ? { encoding: options === true ? 'utf-8' : options } : options === undefined || options === null ? {} : options
  const limit = o.limit === undefined || o.limit === null ? Infinity : bytes(o.limit)
  const encoding = o.encoding === undefined || o.encoding === null ? undefined : String(o.encoding).toLowerCase()
  if (encoding !== undefined && encoding !== 'utf-8' && encoding !== 'utf8')
    outside(`raw-body with the encoding ${o.encoding}`)
  const run = (resolve, reject) => {
    const length = o.length === undefined || o.length === null ? undefined : Number(o.length)
    const headers = length === undefined ? {} : { 'content-length': String(length) }
    readStream(stream, headers, limit, false, (err, text, raw) => {
      if (err !== undefined) reject(err)
      else resolve(encoding === undefined ? raw : text)
    })
  }
  if (typeof callback === 'function') {
    run((v) => callback(null, v), (e) => callback(e))
    return undefined
  }
  return new Promise(run)
}

function readBody(req, limit, done) {
  readStream(req, req.headers, limit, true, done)
}

// `wait`: report an error only once the stream has been read through (body-parser's `dump`).
function readStream(req, reqHeaders, limit, wait, done) {
  const declared = reqHeaders['content-length'] === undefined ? undefined : parseInt(reqHeaders['content-length'], 10)
  let finished = false
  const fail = (error) => {
    if (finished) return
    finished = true
    // body-parser answers once the request has been read through.
    const after = () => done(error)
    if (!wait || req.readableEnded) after()
    else {
      req.removeAllListeners('data')
      req.on('data', () => {})
      req.once('end', after)
      req.resume()
    }
  }
  if (declared !== undefined && declared > limit) {
    fail(httpError(413, 'request entity too large', { expected: declared, length: declared, limit, type: 'entity.too.large' }))
    return
  }
  const chunks = []
  let received = 0
  req.on('data', (chunk) => {
    if (finished) return
    const b = typeof chunk === 'string' ? Buffer.from(chunk) : chunk
    received += b.length
    if (received > limit) {
      fail(httpError(413, 'request entity too large', { limit, received, type: 'entity.too.large' }))
      return
    }
    chunks.push(b)
  })
  req.once('end', () => {
    if (finished) return
    finished = true
    if (declared !== undefined && received !== declared) {
      done(httpError(400, 'request size did not match content length', { expected: declared, length: declared, received, type: 'request.size.invalid' }))
      return
    }
    const raw = Buffer.concat(chunks)
    done(undefined, raw.toString('utf8'), raw)
  })
}

function json(options) {
  const o = options === undefined ? {} : options
  const limit = bytes(o.limit === undefined ? '100kb' : o.limit)
  const strict = o.strict !== false
  if (o.type !== undefined && o.type !== 'application/json') outside('express.json with a type option')
  if (o.reviver !== undefined || o.verify !== undefined) outside('express.json with a reviver or verify')
  return function jsonParser(req, res, next) {
    if (req._body) return next()
    req.body = req.body || {}
    if (!hasBody(req)) return next()
    const ct = req.headers['content-type']
    if (ct === undefined || parseType(ct).type !== 'application/json') return next()
    const charset = (parseType(ct).params.charset || 'utf-8').toLowerCase()
    if (charset.slice(0, 4) !== 'utf-') {
      next(httpError(415, 'unsupported charset "' + charset.toUpperCase() + '"', { charset, type: 'charset.unsupported' }))
      return
    }
    if (charset !== 'utf-8') outside(`express.json: the charset ${charset}`)
    const encoding = (req.headers['content-encoding'] || 'identity').toLowerCase()
    if (encoding !== 'identity') outside(`express.json: a ${encoding} body`)
    req._body = true
    readBody(req, limit, (err, body) => {
      if (err !== undefined) return next(err)
      if (body.length === 0) {
        req.body = {}
        return next()
      }
      if (strict) {
        const m = /^[\x20\x09\x0a\x0d]*([^\x20\x09\x0a\x0d])/.exec(body)
        const first = m === null ? undefined : m[1]
        if (first !== '{' && first !== '[') {
          const error = new SyntaxError('Unexpected token in JSON (strict mode)')
          error.body = body
          return next(httpError(400, error, { type: 'entity.parse.failed' }))
        }
      }
      try {
        req.body = JSON.parse(body)
      } catch (e) {
        e.body = body
        return next(httpError(400, e, { type: 'entity.parse.failed' }))
      }
      next()
    })
  }
}

express.json = json
express.urlencoded = () => outside('express.urlencoded')
express.static = () => outside('express.static')
express.raw = () => outside('express.raw')
express.text = () => outside('express.text')
express.Router = () => outside('express.Router')

export { json }
