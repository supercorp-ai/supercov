import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { once } from 'node:events'

test('a cloned request and the original each read the whole body', async () => {
  const request = new Request('http://127.0.0.1/x', { method: 'POST', body: '{"a":1}', headers: { 'x-k': 'v' } })
  const copy = request.clone()
  assert.deepEqual([copy.method, copy.url, copy.headers.get('x-k')], ['POST', 'http://127.0.0.1/x', 'v'])
  assert.deepEqual(await copy.json(), { a: 1 })
  assert.equal(await request.text(), '{"a":1}')
  assert.equal(request.bodyUsed, true)
  assert.throws(() => request.clone(), TypeError)
})

test('a cloned response from the network and the original each read the whole body', async () => {
  const server = createServer((req, res) => {
    res.writeHead(201, { 'content-type': 'text/plain' })
    res.write('one ')
    setTimeout(() => res.end('two'), 5)
  })
  server.listen(0)
  await once(server, 'listening')
  const response = await fetch(`http://127.0.0.1:${server.address().port}/`)
  const copy = response.clone()
  assert.deepEqual([copy.status, copy.ok, copy.headers.get('content-type')], [201, true, 'text/plain'])
  const [a, b] = await Promise.all([response.text(), copy.text()])
  assert.deepEqual([a, b], ['one two', 'one two'])
  server.close()
})

test('a response without a body clones to one without a body', async () => {
  const copy = new Response(null, { status: 204 }).clone()
  assert.deepEqual([copy.status, copy.body], [204, null])
})

test('fetch of a request sends its method, headers and body', async () => {
  const seen = []
  const server = createServer((req, res) => {
    let body = ''
    req.setEncoding('utf8').on('data', (c) => (body += c))
    req.on('end', () => {
      seen.push([req.method, req.headers['x-k'], req.headers['content-type'], body])
      res.end('ok')
    })
  })
  server.listen(0)
  await once(server, 'listening')
  const url = `http://127.0.0.1:${server.address().port}/`
  const request = new Request(url, { method: 'POST', headers: { 'x-k': 'v', 'content-type': 'application/json' }, body: '{"a":1}' })
  assert.equal(await (await fetch(request.clone())).text(), 'ok')
  assert.equal(await (await fetch(request, { method: 'PUT' })).text(), 'ok')
  assert.deepEqual(seen, [['POST', 'v', 'application/json', '{"a":1}'], ['PUT', 'v', 'application/json', '{"a":1}']])
  server.close()
})
