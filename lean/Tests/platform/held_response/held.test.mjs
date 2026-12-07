import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { once } from 'node:events'

// A fetched response whose body is read through a pull stream (a reader that holds the body
// until its output drains), as a bridge reads an event stream.
function readWhile(response, wait) {
  const reader = response.body.getReader()
  const held = new Response(
    new ReadableStream({
      async pull(controller) {
        await wait()
        const { done, value } = await reader.read()
        if (done) controller.close()
        else controller.enqueue(value)
      },
      cancel: (reason) => reader.cancel(reason),
    }),
    { status: response.status, statusText: response.statusText, headers: response.headers },
  )
  return held
}

test('an open event stream read through a pull stream', async (t) => {
  let res
  const server = createServer((req, r) => {
    res = r
    r.writeHead(200, { 'content-type': 'text/event-stream' })
    r.write('event: endpoint\ndata: /messages\n\n')
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  t.after(() => server.close())
  const response = await fetch(`http://127.0.0.1:${server.address().port}/sse`)
  const held = readWhile(response, () => undefined)
  assert.equal(held.status, 200)
  assert.equal(held.headers.get('content-type'), 'text/event-stream')
  const reader = held.body.getReader()
  const first = await reader.read()
  assert.equal(first.done, false)
  assert.equal(Buffer.from(first.value).toString(), 'event: endpoint\ndata: /messages\n\n')
  const next = reader.read()
  res.write('data: two\n\n')
  const second = await next
  assert.equal(Buffer.from(second.value).toString(), 'data: two\n\n')
  const end = reader.read()
  res.end()
  assert.equal((await end).done, true)
})
