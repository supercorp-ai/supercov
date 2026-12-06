// cors 2.8 for programs run in Lean: the middleware's headers for simple and preflight
// requests, as the package sets them.
function isOriginAllowed(origin, allowed) {
  if (Array.isArray(allowed)) return allowed.some((a) => isOriginAllowed(origin, a))
  if (typeof allowed === 'string' || allowed instanceof String) return origin === allowed
  if (allowed instanceof RegExp) return allowed.test(origin)
  return !!allowed
}

function configureOrigin(options, req) {
  const requestOrigin = req.headers.origin
  const headers = []
  if (!options.origin || options.origin === '*') {
    headers.push([{ key: 'Access-Control-Allow-Origin', value: '*' }])
  } else if (typeof options.origin === 'string' || options.origin instanceof String) {
    headers.push([{ key: 'Access-Control-Allow-Origin', value: options.origin }])
    headers.push([{ key: 'Vary', value: 'Origin' }])
  } else {
    const allowed = isOriginAllowed(requestOrigin, options.origin)
    headers.push([{ key: 'Access-Control-Allow-Origin', value: allowed ? requestOrigin : false }])
    headers.push([{ key: 'Vary', value: 'Origin' }])
  }
  return headers
}

function configureMethods(options) {
  const methods = Array.isArray(options.methods) ? options.methods.join(',') : options.methods
  return { key: 'Access-Control-Allow-Methods', value: methods }
}

function configureCredentials(options) {
  return options.credentials === true ? { key: 'Access-Control-Allow-Credentials', value: 'true' } : null
}

function configureAllowedHeaders(options, req) {
  let allowed = options.allowedHeaders || options.headers
  const headers = []
  if (!allowed) {
    allowed = req.headers['access-control-request-headers']
    headers.push([{ key: 'Vary', value: 'Access-Control-Request-Headers' }])
  } else if (Array.isArray(allowed)) {
    allowed = allowed.join(',')
  }
  if (allowed && allowed.length) headers.push([{ key: 'Access-Control-Allow-Headers', value: allowed }])
  return headers
}

function configureExposedHeaders(options) {
  let headers = options.exposedHeaders
  if (!headers) return null
  if (Array.isArray(headers)) headers = headers.join(',')
  return headers && headers.length ? { key: 'Access-Control-Expose-Headers', value: headers } : null
}

function configureMaxAge(options) {
  const maxAge = (typeof options.maxAge === 'number' || options.maxAge) && options.maxAge.toString()
  return maxAge && maxAge.length ? { key: 'Access-Control-Max-Age', value: maxAge } : null
}

function vary(res, field) {
  const old = res.getHeader('Vary')
  const header = old === undefined ? '' : Array.isArray(old) ? old.join(', ') : String(old)
  const split = (h) =>
    String(h)
      .split(',')
      .map((s) => s.trim())
      .filter((s) => s !== '')
  const fields = split(field)
  if (fields.includes('*')) {
    res.setHeader('Vary', '*')
    return
  }
  const seen = split(header.toLowerCase())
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

function applyHeaders(headers, res) {
  for (const header of headers) {
    if (!header) continue
    if (Array.isArray(header)) applyHeaders(header, res)
    else if (header.key === 'Vary' && header.value) vary(res, header.value)
    else if (header.value) res.setHeader(header.key, header.value)
  }
}

function cors(options, req, res, next) {
  const headers = []
  const method = typeof req.method === 'string' ? req.method.toUpperCase() : undefined
  if (method === 'OPTIONS') {
    headers.push(configureOrigin(options, req))
    headers.push(configureCredentials(options))
    headers.push(configureMethods(options))
    headers.push(configureAllowedHeaders(options, req))
    headers.push(configureMaxAge(options))
    headers.push(configureExposedHeaders(options))
    applyHeaders(headers, res)
    if (options.preflightContinue) next()
    else {
      res.statusCode = options.optionsSuccessStatus
      res.setHeader('Content-Length', '0')
      res.end()
    }
  } else {
    headers.push(configureOrigin(options, req))
    headers.push(configureCredentials(options))
    headers.push(configureExposedHeaders(options))
    applyHeaders(headers, res)
    next()
  }
}

const defaults = { origin: '*', methods: 'GET,HEAD,PUT,PATCH,POST,DELETE', preflightContinue: false, optionsSuccessStatus: 204 }

export default function middlewareWrapper(o) {
  const optionsCallback = typeof o === 'function' ? o : (req, cb) => cb(null, o)
  return function corsMiddleware(req, res, next) {
    optionsCallback(req, (err, options) => {
      if (err) return next(err)
      const corsOptions = Object.assign({}, defaults, options)
      let originCallback = null
      if (corsOptions.origin && typeof corsOptions.origin === 'function') originCallback = corsOptions.origin
      else if (corsOptions.origin) originCallback = (origin, cb) => cb(null, corsOptions.origin)
      if (originCallback === null) return next()
      originCallback(req.headers.origin, (err2, origin) => {
        if (err2 || !origin) next(err2)
        else {
          corsOptions.origin = origin
          cors(corsOptions, req, res, next)
        }
      })
    })
  }
}
