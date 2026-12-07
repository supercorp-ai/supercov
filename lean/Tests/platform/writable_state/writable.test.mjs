import { test } from 'node:test'
import assert from 'node:assert/strict'
import { Writable, PassThrough, Transform } from 'node:stream'
import { createServer, get } from 'node:http'

test('one write at a time: later chunks wait in the buffer, drain once it empties', async () => {
  const log = []
  const pending = []
  const w = new Writable({
    highWaterMark: 4,
    write(chunk, _enc, cb) {
      log.push(`write ${chunk}`)
      pending.push(cb)
    },
  })
  w.on('drain', () => log.push('drain'))
  log.push(w.write('ab', () => log.push('cb ab')), w.writableLength, w.writableNeedDrain)
  log.push(w.write('cde', () => log.push('cb cde')), w.writableLength, w.writableNeedDrain)
  pending.shift()()
  log.push(`length ${w.writableLength}`)
  await new Promise((r) => setImmediate(r))
  pending.shift()()
  log.push(`length ${w.writableLength}`)
  await new Promise((r) => setImmediate(r))
  // a callback called later starts the next buffered write, then runs its own callback and any
  // drain at once
  assert.deepEqual(log, ['write ab', true, 2, false, false, 5, true, 'write cde', 'cb ab', 'length 3', 'drain', 'cb cde', 'length 0'])
})

test('a write over the mark that completes synchronously returns true and needs no drain', async () => {
  const log = []
  const w = new Writable({ write: (_c, _e, cb) => cb() })
  w.on('drain', () => log.push('drain'))
  log.push(w.write(Buffer.alloc(20000)), w.writableNeedDrain, w.writableLength)
  await new Promise((r) => setImmediate(r))
  log.push(w.writableNeedDrain, w.write('x'))
  assert.deepEqual(log, [true, false, 0, false, true])
  const pending = []
  const v = new Writable({ highWaterMark: 4, write: (_c, _e, cb) => pending.push(cb) })
  v.on('drain', () => log.push('v drain'))
  log.push(v.write('abcdef'), v.writableNeedDrain)
  pending.shift()()
  log.push('after cb', v.writableNeedDrain)
  assert.deepEqual(log.slice(5), [false, true, 'v drain', 'after cb', false])
})

test('end waits for buffered writes; destroy fails them and clears the need to drain', async () => {
  const log = []
  let release
  const w = new Writable({
    highWaterMark: 1,
    write(chunk, _enc, cb) {
      log.push(`write ${chunk}`)
      release = cb
    },
    final(cb) {
      log.push('final')
      cb()
    },
  })
  w.write('a')
  w.write('b')
  w.end('c', () => log.push('end cb'))
  await new Promise((r) => setImmediate(r))
  log.push('release a')
  release()
  await new Promise((r) => setImmediate(r))
  log.push('release b')
  release()
  await new Promise((r) => setImmediate(r))
  release()
  await new Promise((r) => setImmediate(r))
  assert.deepEqual(log, ['write a', 'release a', 'write b', 'release b', 'write c', 'final', 'end cb'])

  const errors = []
  const d = new Writable({ highWaterMark: 1, write: () => {} })
  d.write('x', () => errors.push('x called'))
  d.write('y', () => errors.push('y called'))
  assert.equal(d.writableNeedDrain, true)
  d.destroy()
  assert.equal(d.writableNeedDrain, false)
  d.write('z', (e) => errors.push(e.code))
  d.on('error', (e) => errors.push(`error ${e.code}`))
  await new Promise((r) => setImmediate(r))
  // the buffered write is dropped without its callback; a write after destroy fails, with no
  // 'error' event
  assert.deepEqual(errors, ['ERR_STREAM_DESTROYED'])
})

test('a transform flushes after its pending writes', async () => {
  const out = []
  let hold
  const t = new Transform({
    transform(chunk, _enc, cb) {
      if (String(chunk) === 'slow') hold = () => cb(null, 'SLOW')
      else cb(null, String(chunk).toUpperCase())
    },
    flush(cb) {
      cb(null, 'FLUSH')
    },
  })
  t.on('data', (c) => out.push(String(c)))
  const ended = new Promise((r) => t.on('end', r))
  t.write('a')
  t.write('slow')
  t.write('b')
  t.end()
  await new Promise((r) => setImmediate(r))
  out.push('|')
  hold()
  await ended
  assert.deepEqual(out, ['A', '|', 'SLOW', 'B', 'FLUSH'])
  const p = new PassThrough()
  assert.equal(p.write('x'), true)
})

test('a response cut off after its head errors only with an error listener', async () => {
  const seen = []
  const server = createServer((_req, res) => {
    res.write('part')
    setImmediate(() => res.destroy())
  })
  await new Promise((r) => server.listen(0, '127.0.0.1', r))
  const { port } = server.address()
  const fetchOnce = (listen) =>
    new Promise((resolve) => {
      get(`http://127.0.0.1:${port}`, (res) => {
        res.on('aborted', () => seen.push('aborted'))
        if (listen) res.on('error', (e) => seen.push(`error ${e.code} ${e.message}`))
        res.on('close', resolve)
        res.resume()
      }).on('error', (e) => seen.push(`request error ${e.message}`))
    })
  await fetchOnce(false)
  await fetchOnce(true)
  server.close()
  assert.deepEqual(seen, ['aborted', 'aborted', 'error ECONNRESET aborted'])
})
