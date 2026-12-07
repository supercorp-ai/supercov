import { test } from 'node:test'
import assert from 'node:assert/strict'
import { Readable } from 'node:stream'
import { spawn } from 'node:child_process'

async function* count(n) {
  for (let i = 0; i < n; i++) yield i
  return 'end'
}

test('for await over an async generator', async () => {
  const seen = []
  for await (const x of count(3)) seen.push(x)
  assert.deepEqual(seen, [0, 1, 2])
})

test('next, return value, then done', async () => {
  const g = count(1)
  assert.deepEqual(await g.next(), { value: 0, done: false })
  assert.deepEqual(await g.next(), { value: 'end', done: true })
  assert.deepEqual(await g.next(), { value: undefined, done: true })
})

test('a break runs the body finally', async () => {
  const log = []
  async function* gen() {
    try {
      yield 1
      yield 2
      log.push('after')
    } catch (e) {
      log.push('caught')
    } finally {
      log.push('finally')
    }
  }
  for await (const x of gen()) {
    log.push(x)
    break
  }
  assert.deepEqual(log, [1, 'finally'])
})

test('throw() at a yield is caught by the body', async () => {
  async function* gen() {
    try {
      yield 1
    } catch (e) {
      yield 'caught ' + e
    }
  }
  const g = gen()
  await g.next()
  assert.deepEqual(await g.throw('x'), { value: 'caught x', done: false })
  assert.deepEqual(await g.next(), { value: undefined, done: true })
})

test('return() before the start and queued requests', async () => {
  const g = count(5)
  assert.deepEqual(await g.return(7), { value: 7, done: true })
  const h = count(2)
  const ps = [h.next(), h.next(), h.next(), h.next()]
  assert.deepEqual(await Promise.all(ps), [
    { value: 0, done: false },
    { value: 1, done: false },
    { value: 'end', done: true },
    { value: undefined, done: true },
  ])
})

test('yielded promises are awaited, a body throw rejects', async () => {
  async function* gen() {
    yield Promise.resolve('p')
    throw new Error('boom')
  }
  const g = gen()
  assert.deepEqual(await g.next(), { value: 'p', done: false })
  await assert.rejects(g.next(), /boom/)
  assert.deepEqual(await g.next(), { value: undefined, done: true })
})

test('lines of a stream, as a class method', async () => {
  class Lines {
    constructor(stream) {
      this.stream = stream
    }
    async *[Symbol.asyncIterator]() {
      let buffered = ''
      for await (const chunk of this.stream) {
        buffered += chunk
        let end
        while ((end = buffered.indexOf('\n')) !== -1) {
          yield buffered.slice(0, end)
          buffered = buffered.slice(end + 1)
        }
      }
    }
  }
  const out = []
  for await (const line of new Lines(Readable.from(['a\nb', 'c\n', 'd\n']))) out.push(line)
  assert.deepEqual(out, ['a', 'bc', 'd'])
})

test('a spawned peer reads stdin lines through an async generator', async () => {
  const child = spawn('node', ['lines-peer.mjs'], { stdio: ['pipe', 'pipe', 'pipe'] })
  child.stdout.setEncoding('utf8')
  let out = ''
  const got = new Promise((resolve) =>
    child.stdout.on('data', (c) => {
      out += c
      if (out.split('\n').length > 2) resolve()
    }),
  )
  child.stdin.write('{"id":1}\n\n{"id"')
  child.stdin.write(':2}\n')
  await got
  child.stdin.end()
  assert.equal(out, '{"id":1,"ok":true}\n{"id":2,"ok":true}\n')
})
