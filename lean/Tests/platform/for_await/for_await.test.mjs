import { test } from 'node:test'
import assert from 'node:assert/strict'
import { Readable, PassThrough } from 'node:stream'
import { createServer } from 'node:http'
import { once } from 'node:events'

test('for await over a stream reads its chunks until it ends', async () => {
  const s = new PassThrough()
  setTimeout(() => {
    s.write('a')
    s.write('b')
    setTimeout(() => s.end('c'), 2)
  }, 1)
  let text = ''
  for await (const chunk of s) text += chunk
  assert.equal(text, 'abc')
})

test('for await over a stream that errors rejects', async () => {
  const s = new PassThrough()
  setTimeout(() => s.destroy(new Error('boom')), 1)
  await assert.rejects(async () => {
    for await (const chunk of s) void chunk
  }, /boom/)
})

test('for await over an object with an async iterator, and a throw closes it', async () => {
  const seen = []
  const source = {
    [Symbol.asyncIterator]() {
      let i = 0
      return {
        next: async () => (i < 3 ? { value: i++, done: false } : { value: undefined, done: true }),
        return: async () => {
          seen.push('closed')
          return { done: true }
        },
      }
    },
  }
  for await (const x of source) seen.push(x)
  try {
    for await (const x of source) {
      seen.push(x)
      if (x === 1) throw new Error('stop')
    }
  } catch (e) {
    seen.push(e.message)
  }
  assert.deepEqual(seen, [0, 1, 2, 0, 1, 'closed', 'stop'])
})

test('for await over arrays and promises keeps their order', async () => {
  const order = []
  const run = async () => {
    for await (const x of [1, Promise.resolve(2), 3]) order.push(x)
    order.push('done')
  }
  const p = run()
  order.push('sync')
  await Promise.resolve()
  order.push('tick')
  await p
  assert.deepEqual(order, ['sync', 'tick', 1, 2, 3, 'done'])
})

test('a server reads a request body with for await', async () => {
  const server = createServer(async (req, res) => {
    let body = ''
    for await (const chunk of req) body += chunk
    res.end(req.method + ' ' + body)
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const response = await fetch(`http://127.0.0.1:${server.address().port}/`, { method: 'POST', body: 'hi' })
  assert.equal(await response.text(), 'POST hi')
  server.close()
})

test('break out of for await closes the iterator, and a stream it read stops', async () => {
  const seen = []
  const source = {
    [Symbol.asyncIterator]() {
      let i = 0
      return {
        next: async () => ({ value: i++, done: false }),
        return: async () => {
          seen.push('closed')
          return { done: true }
        },
      }
    },
  }
  for await (const x of source) {
    if (x === 2) break
    seen.push(x)
  }
  seen.push('after')
  assert.deepEqual(seen, [0, 1, 'closed', 'after'])
  const s = new PassThrough()
  s.write('a')
  s.write('b')
  for await (const chunk of s) {
    seen.push(String(chunk))
    break
  }
  await new Promise((resolve) => setTimeout(resolve, 1))
  assert.equal(s.destroyed, true)
})
