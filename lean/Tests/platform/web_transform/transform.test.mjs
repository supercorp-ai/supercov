import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { once } from 'node:events'

async function readAllText(stream) {
  const reader = stream.getReader()
  const parts = []
  for (;;) {
    const { value, done } = await reader.read()
    if (done) return parts
    parts.push(value)
  }
}

test('a TransformStream passes chunks through its transform and flush', async () => {
  const source = new ReadableStream({
    start(c) {
      c.enqueue('a')
      c.enqueue('b')
      c.close()
    },
  })
  const upper = new TransformStream({
    transform(chunk, controller) {
      controller.enqueue(chunk.toUpperCase())
    },
    flush(controller) {
      controller.enqueue('!')
    },
  })
  assert.deepEqual(await readAllText(source.pipeThrough(upper)), ['A', 'B', '!'])
})

test('TextDecoderStream holds a character split across chunks', async () => {
  const bytes = Buffer.from('héllo')
  const source = new ReadableStream({
    start(c) {
      c.enqueue(bytes.subarray(0, 2))
      c.enqueue(bytes.subarray(2))
      c.close()
    },
  })
  const parts = await readAllText(source.pipeThrough(new TextDecoderStream()))
  assert.equal(parts.join(''), 'héllo')
})

test('a subclass of TransformStream parses lines', async () => {
  class Lines extends TransformStream {
    constructor() {
      let rest = ''
      super({
        transform(chunk, controller) {
          const all = rest + chunk
          const lines = all.split('\n')
          rest = lines.pop()
          for (const line of lines) controller.enqueue(line)
        },
        flush(controller) {
          if (rest) controller.enqueue(rest)
        },
      })
    }
  }
  const source = new ReadableStream({
    start(c) {
      c.enqueue('one\ntw')
      c.enqueue('o\nthree')
      c.close()
    },
  })
  assert.deepEqual(await readAllText(source.pipeThrough(new Lines())), ['one', 'two', 'three'])
})

test('a fetch body through TextDecoderStream', async () => {
  const server = createServer((req, res) => {
    res.writeHead(200, { 'content-type': 'text/event-stream' })
    res.write('data: 1\n\n')
    setTimeout(() => res.end('data: 2\n\n'), 2)
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const response = await fetch(`http://127.0.0.1:${server.address().port}/`)
  const text = (await readAllText(response.body.pipeThrough(new TextDecoderStream()))).join('')
  assert.equal(text, 'data: 1\n\ndata: 2\n\n')
  server.close()
})

test('a WritableStream sink sees writes in order, then close', async () => {
  const seen = []
  const ws = new WritableStream({
    write(chunk) {
      seen.push(chunk)
    },
    close() {
      seen.push('closed')
    },
  })
  const writer = ws.getWriter()
  await writer.write(1)
  await writer.write(2)
  await writer.close()
  assert.deepEqual(seen, [1, 2, 'closed'])
})
