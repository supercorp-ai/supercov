import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createServer, request as httpRequest } from 'node:http'
import { once } from 'node:events'

// A proxy that forwards each request with http.request, piping the request body up and the
// response body down, as test suites put one between a client and a server.
function proxyTo(port) {
  return createServer((req, res) => {
    const upstream = httpRequest({ hostname: '127.0.0.1', port, path: req.url, method: req.method, headers: req.headers })
    upstream.on('response', (response) => {
      res.writeHead(response.statusCode ?? 502, response.headers)
      response.pipe(res)
    })
    upstream.on('error', () => res.destroy())
    req.pipe(upstream)
  })
}

async function listening(server) {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  return server.address().port
}

test('a GET through the proxy', async () => {
  const origin = createServer((req, res) => {
    res.writeHead(200, { 'content-type': 'text/plain', 'x-seen': req.headers['x-in'] ?? '' })
    res.end('hello ' + req.url)
  })
  const port = await listening(origin)
  const proxy = proxyTo(port)
  const via = await listening(proxy)
  const response = await fetch(`http://127.0.0.1:${via}/a?b=1`, { headers: { 'x-in': 'yes' } })
  assert.equal(response.status, 200)
  assert.equal(response.headers.get('x-seen'), 'yes')
  assert.equal(await response.text(), 'hello /a?b=1')
  proxy.close()
  origin.close()
})

test('a POST body through the proxy', async () => {
  const origin = createServer(async (req, res) => {
    let body = ''
    for await (const chunk of req) body += chunk
    res.writeHead(201)
    res.end(req.method + ' ' + body)
  })
  const port = await listening(origin)
  const proxy = proxyTo(port)
  const via = await listening(proxy)
  const response = await fetch(`http://127.0.0.1:${via}/`, { method: 'POST', body: JSON.stringify({ a: 1 }), headers: { 'content-type': 'application/json' } })
  assert.equal(response.status, 201)
  assert.equal(await response.text(), 'POST {"a":1}')
  proxy.close()
  origin.close()
})

test('a streamed response read chunk by chunk through the proxy', async () => {
  const origin = createServer((req, res) => {
    res.writeHead(200, { 'content-type': 'text/event-stream' })
    res.write('data: one\n\n')
    setTimeout(() => res.write('data: two\n\n'), 5)
  })
  const port = await listening(origin)
  const proxy = proxyTo(port)
  const via = await listening(proxy)
  const abort = new AbortController()
  const response = await fetch(`http://127.0.0.1:${via}/`, { signal: abort.signal })
  const reader = response.body.getReader()
  const decoder = new TextDecoder()
  let text = ''
  while (!text.includes('two')) {
    const { value, done } = await reader.read()
    assert.equal(done, false)
    text += decoder.decode(value, { stream: true })
  }
  assert.equal(text, 'data: one\n\ndata: two\n\n')
  abort.abort()
  proxy.closeAllConnections()
  origin.closeAllConnections()
  proxy.close()
  origin.close()
})

test('an aborted fetch closes the response the server was streaming', async () => {
  const events = []
  let closed
  const done = new Promise((resolve) => (closed = resolve))
  const origin = createServer((req, res) => {
    res.writeHead(200, { 'content-type': 'text/event-stream' })
    res.write('data: one\n\n')
    res.on('close', () => {
      events.push(['res close', res.writableFinished])
      closed()
    })
  })
  const port = await listening(origin)
  const abort = new AbortController()
  const response = await fetch(`http://127.0.0.1:${port}/`, { signal: abort.signal })
  const reader = response.body.getReader()
  await reader.read()
  abort.abort()
  await done
  assert.deepEqual(events, [['res close', false]])
  origin.close()
})

test('a destroyed upstream request closes the response through the proxy', async () => {
  let closed
  const done = new Promise((resolve) => (closed = resolve))
  const origin = createServer((req, res) => {
    res.writeHead(200, { 'content-type': 'text/event-stream' })
    res.write('data: one\n\n')
    res.on('close', () => closed(res.writableFinished))
  })
  const port = await listening(origin)
  const req = httpRequest({ hostname: '127.0.0.1', port, path: '/' })
  req.on('error', () => {})
  req.on('response', (response) => response.once('data', () => req.destroy()))
  req.end()
  assert.equal(await done, false)
  origin.close()
})
