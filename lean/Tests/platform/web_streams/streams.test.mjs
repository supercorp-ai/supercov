// Web ReadableStream (start, pull, cancel, one reader), Response bodies over it, and TextDecoder
// with `fatal`: values and the order callbacks run in.
import { test } from 'node:test'
import assert from 'node:assert'

const tick = () => new Promise((resolve) => setTimeout(resolve, 0))

test('start, enqueue, close and reads in order', async () => {
  const log = []
  let c
  const s = new ReadableStream({ start(controller) { c = controller; log.push('start ' + controller.desiredSize) } })
  log.push('locked ' + s.locked)
  c.enqueue('a')
  log.push('size ' + c.desiredSize)
  const r = s.getReader()
  log.push('locked ' + s.locked)
  const p1 = r.read().then((x) => log.push('r1 ' + JSON.stringify(x)))
  const p2 = r.read().then((x) => log.push('r2 ' + JSON.stringify(x)))
  Promise.resolve().then(() => log.push('micro'))
  c.enqueue('b')
  c.close()
  const p3 = r.read().then((x) => log.push('r3 ' + JSON.stringify(x)))
  await Promise.all([p1, p2, p3])
  await r.closed
  log.push('closed')
  assert.throws(() => c.enqueue('c'), TypeError)
  assert.deepStrictEqual(log, ['start 1', 'locked false', 'size 0', 'locked true', 'r1 {"done":false,"value":"a"}', 'micro', 'r2 {"value":"b","done":false}', 'r3 {"done":true}', 'closed'])
})

test('pull runs after start and whenever the queue empties', async () => {
  const log = []
  let n = 0
  const s = new ReadableStream({
    start() { log.push('start') },
    pull(controller) {
      n++
      log.push('pull ' + n)
      if (n <= 3) controller.enqueue(n)
      else controller.close()
    },
  })
  log.push('made')
  await tick()
  log.push('tick')
  const r = s.getReader()
  for (;;) {
    const { value, done } = await r.read()
    log.push(done ? 'done' : 'value ' + value)
    if (done) break
  }
  assert.deepStrictEqual(log, ['start', 'made', 'pull 1', 'tick', 'pull 2', 'value 1', 'pull 3', 'value 2', 'pull 4', 'value 3', 'done'])
})

test('cancel, errors and a released lock', async () => {
  const log = []
  let c
  const s = new ReadableStream({ start(controller) { c = controller }, cancel(reason) { log.push('cancel ' + reason) } })
  const r = s.getReader()
  assert.throws(() => s.getReader(), TypeError)
  await assert.rejects(s.cancel('x'), TypeError)
  const pending = r.read()
  await r.cancel('why')
  log.push(JSON.stringify(await pending))
  r.releaseLock()
  log.push('locked ' + s.locked)
  await assert.rejects(r.read(), TypeError)
  const e = new ReadableStream({ start(controller) { controller.error(new Error('boom')) } })
  await assert.rejects(e.getReader().read(), /boom/)
  log.push(String(c.desiredSize))
  assert.deepStrictEqual(log, ['cancel why', '{"done":true}', 'locked false', '0'])
})

test('Response bodies: null, text, bytes and a stream', async () => {
  const empty = new Response(null, { status: 204 })
  assert.strictEqual(empty.body, null)
  assert.strictEqual(await empty.text(), '')
  const text = new Response('hi')
  assert.strictEqual(text.headers.get('content-type'), 'text/plain;charset=UTF-8')
  assert.strictEqual(await text.text(), 'hi')
  const bytes = new Response(new TextEncoder().encode('ok'))
  assert.strictEqual(bytes.headers.get('content-type'), null)
  assert.strictEqual(await bytes.text(), 'ok')
  const stream = new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode('a')); c.enqueue(new TextEncoder().encode('b')); c.close() } })
  const res = new Response(stream, { status: 201, headers: { 'Content-Type': 'text/event-stream' } })
  assert.strictEqual(res.body, stream)
  assert.strictEqual(res.bodyUsed, false)
  assert.strictEqual(await res.text(), 'ab')
  assert.strictEqual(res.bodyUsed, true)
  assert.strictEqual(res.status, 201)
  const req = new Request('http://x.test/p', { method: 'POST', body: new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode('{"a":1}')); c.close() } }), duplex: 'half' })
  assert.deepStrictEqual(await req.json(), { a: 1 })
  const j = Response.json({ ok: true }, { status: 404, headers: { 'Content-Type': 'application/json' } })
  assert.deepStrictEqual([j.status, j.headers.get('content-type'), await j.text()], [404, 'application/json', '{"ok":true}'])
  assert.strictEqual(Response.json([1]).headers.get('content-type'), 'application/json')
})

test('TextDecoder with fatal', () => {
  const cases = [[0x61], [0xff], [0xc0, 0x80], [0xe2, 0x82, 0xac], [0xed, 0xa0, 0x80], [0xf0, 0x9f, 0x98, 0x80], [0xf4, 0x90, 0x80, 0x80], [0xe2, 0x82], [0xef, 0xbb, 0xbf, 0x41]]
  const out = cases.map((c) => {
    try {
      return new TextDecoder('utf-8', { fatal: true }).decode(Buffer.from(c))
    } catch (e) {
      return e.name + ' ' + e.code
    }
  })
  const bad = 'TypeError ERR_ENCODING_INVALID_ENCODED_DATA'
  assert.deepStrictEqual(out, ['a', bad, bad, '€', bad, '\u{1F600}', bad, bad, 'A'])
  const d = new TextDecoder('utf-8', { fatal: true })
  assert.strictEqual(d.decode(Buffer.from([0xe2, 0x82]), { stream: true }) + d.decode(Buffer.from([0xac])), '€')
  assert.strictEqual(d.fatal, true)
})

test('for await over a ReadableStream and a response body', async () => {
  const chunks = []
  const s = new ReadableStream({
    start(c) {
      c.enqueue('a')
      c.enqueue('b')
      c.close()
    },
  })
  for await (const x of s) chunks.push(x)
  assert.deepEqual(chunks, ['a', 'b'])
  assert.equal(s.locked, false)
  const res = new Response('hello')
  let text = ''
  for await (const bytes of res.body) text += new TextDecoder().decode(bytes)
  assert.equal(text, 'hello')
  let cancelled = null
  const t = new ReadableStream({
    pull(c) {
      c.enqueue('x')
    },
    cancel(reason) {
      cancelled = reason ?? 'none'
    },
  })
  for await (const x of t) {
    chunks.push(x)
    break
  }
  assert.equal(cancelled, 'none')
})

test('a high-water mark of 0 pulls only for a read; 2 pulls two ahead', async () => {
  const log = []
  let n = 0
  const lazy = new ReadableStream({ pull: (c) => (log.push(`pull ${n}`), c.enqueue(n++)) }, { highWaterMark: 0 })
  await new Promise((r) => setTimeout(r, 5))
  log.push('read')
  const reader = lazy.getReader()
  log.push((await reader.read()).value)
  await new Promise((r) => setTimeout(r, 5))
  let m = 0
  const eager = new ReadableStream({ pull: (c) => (log.push(`eager ${m}`), c.enqueue(m++)) }, { highWaterMark: 2 })
  await new Promise((r) => setTimeout(r, 5))
  log.push(eager.locked)
  assert.deepEqual(log, ['read', 'pull 0', 0, 'eager 0', 'eager 1', false])
})
