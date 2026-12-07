import { test } from 'node:test'
import assert from 'node:assert/strict'
import { PassThrough, Readable } from 'node:stream'

test('a flowing stream with nothing buffered emits a pushed chunk at once', async () => {
  const log = []
  const p = new PassThrough()
  p.on('data', (c) => log.push(`data ${c}`))
  log.push('w1')
  p.write('a')
  log.push('w2')
  p.write('b')
  log.push('sync end')
  await new Promise((r) => setImmediate(r))
  const q = new PassThrough()
  q.setEncoding('utf8')
  q.on('data', (c) => log.push(`q ${c}`))
  q.write(Buffer.from([0xc3]))
  log.push('half')
  q.write(Buffer.from([0xa9]))
  log.push('whole')
  const r2 = new PassThrough()
  r2.write('early')
  r2.on('data', (c) => log.push(`r2 ${c}`))
  r2.write('late')
  log.push('after r2')
  await new Promise((r) => setImmediate(r))
  assert.deepEqual(log, ['w1', 'data a', 'w2', 'data b', 'sync end', 'half', 'q é', 'whole', 'after r2', 'r2 early', 'r2 late'])
})

test('a chunk pushed inside _read waits; one pushed while paused waits for resume', async () => {
  const log = []
  let n = 0
  const r = new Readable({
    read() {
      log.push(`read ${n}`)
      this.push(n < 2 ? String(n++) : null)
    },
  })
  r.on('data', (c) => log.push(`data ${c}`))
  r.on('end', () => log.push('end'))
  log.push('listening')
  await new Promise((res) => r.on('close', res))
  const p = new PassThrough()
  p.on('data', (c) => log.push(`p ${c}`))
  p.pause()
  p.write('held')
  log.push('paused write')
  p.resume()
  log.push('resumed')
  await new Promise((res) => setImmediate(res))
  assert.deepEqual(log.slice(0, 1), ['listening'])
  assert.deepEqual(log.slice(-3), ['paused write', 'resumed', 'p held'])
})
