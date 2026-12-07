import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { once } from 'node:events'

test('aborting a fetch mid-stream closes the server side: its response, then its request', async () => {
  const events = []
  const server = createServer((req, res) => {
    res.writeHead(200, { 'content-type': 'text/event-stream' })
    res.write('event: endpoint\ndata: /x\n\n')
    req.on('close', () => events.push('req close'))
    res.on('close', () => events.push('res close'))
  })
  server.listen(0)
  await once(server, 'listening')
  const { port } = server.address()
  const abort = new AbortController()
  const response = await fetch(`http://127.0.0.1:${port}/sse`, { signal: abort.signal })
  const reader = response.body.getReader()
  const first = await reader.read()
  assert.equal(new TextDecoder().decode(first.value), 'event: endpoint\ndata: /x\n\n')
  abort.abort()
  await new Promise((r) => setTimeout(r, 50))
  assert.deepEqual(events, ['res close', 'req close'])
  server.close()
})
