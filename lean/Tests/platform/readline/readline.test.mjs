import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createInterface } from 'node:readline'
import { PassThrough } from 'node:stream'

test('lines from chunks, split anywhere, then close', async () => {
  const input = new PassThrough()
  const rl = createInterface({ input })
  const lines = []
  rl.on('line', (line) => lines.push(line))
  const closed = new Promise((resolve) => rl.on('close', resolve))
  input.write('one\ntw')
  input.write('o\r\nthree\n')
  input.end('last')
  await closed
  assert.deepEqual(lines, ['one', 'two', 'three', 'last'])
})

test('for await over an interface yields its lines', async () => {
  const input = new PassThrough()
  const rl = createInterface({ input })
  setTimeout(() => {
    input.write('a\nb\n')
    setTimeout(() => input.end('c\n'), 1)
  }, 1)
  const lines = []
  for await (const line of rl) lines.push(line)
  assert.deepEqual(lines, ['a', 'b', 'c'])
})

test('close mid-chunk: the lines of that chunk still come, later chunks do not', async () => {
  const input = new PassThrough()
  const rl = createInterface({ input })
  const lines = []
  rl.on('line', (line) => {
    lines.push(line)
    if (line === 'stop') rl.close()
  })
  input.write('go\nstop\nafter\n')
  await new Promise((resolve) => setTimeout(resolve, 5))
  input.write('later\n')
  await new Promise((resolve) => setTimeout(resolve, 5))
  assert.deepEqual(lines, ['go', 'stop', 'after'])
})

test('a character split across chunks arrives whole', async () => {
  const input = new PassThrough()
  const rl = createInterface({ input })
  const lines = []
  rl.on('line', (line) => lines.push(line))
  const closed = new Promise((resolve) => rl.on('close', resolve))
  const bytes = Buffer.from('é€\n')
  input.write(bytes.subarray(0, 1))
  input.write(bytes.subarray(1, 3))
  input.end(bytes.subarray(3))
  await closed
  assert.deepEqual(lines, ['é€'])
})
