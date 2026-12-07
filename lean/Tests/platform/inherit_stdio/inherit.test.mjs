import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { join } from 'node:path'

const wrapper = join(process.cwd(), 'wrapper.mjs')

function collect(child) {
  const got = { out: '', err: '', events: [] }
  child.stdout.setEncoding('utf8').on('data', (c) => {
    got.out += c
  })
  child.stderr.setEncoding('utf8').on('data', (c) => {
    got.err += c
  })
  child.stdout.on('end', () => got.events.push('stdout end'))
  child.on('exit', (code) => got.events.push(`exit ${code}`))
  child.on('close', (code) => got.events.push(`close ${code}`))
  return got
}

async function lines(got, n) {
  while (got.out.split('\n').length <= n) await new Promise((r) => setTimeout(r, 10))
}

test('a grandchild with inherited stdio reads and writes its parent pipes', async () => {
  const child = spawn(process.execPath, [wrapper, 'wait'])
  const got = collect(child)
  child.stdin.write('one\n')
  await lines(got, 2)
  child.stdin.write('quit\n')
  await once(child, 'close')
  assert.match(got.out, /^wrapper \d+ peer \d+\necho one ppid-ok=true\n$/)
  assert.equal(got.err, 'err one\n')
  // the peer and the wrapper exit together: which of 'exit' and the end of stdout comes first
  // is up to the OS, but 'close' follows both
  assert.deepEqual([...got.events].sort(), ['close 0', 'exit 0', 'stdout end'])
  assert.equal(got.events[2], 'close 0')
})

test('a pipe stays open while a grandchild holding it runs after its parent exits', async () => {
  const child = spawn(process.execPath, [wrapper, 'early'])
  const got = collect(child)
  await once(child, 'close')
  assert.match(got.out, /^wrapper \d+ peer \d+\ntick 0\ntick 1\ntick 2\n$/)
  assert.deepEqual(got.events, ['exit 0', 'stdout end', 'close 0'])
})

test("a child's stdin is destroyed when it exits: a grandchild reading it sees its end", async () => {
  const child = spawn(process.execPath, [wrapper, 'read'])
  const got = collect(child)
  await once(child, 'close')
  assert.equal(child.stdin.destroyed, true)
  assert.match(got.out, /^wrapper \d+ peer \d+\n$/)
  assert.deepEqual(got.events, ['exit 0', 'stdout end', 'close 0'])
})

test('ignore gives a child an input already at its end and drops its output', async () => {
  const child = spawn(process.execPath, [join(process.cwd(), 'echo-peer.mjs')], { stdio: ['ignore', 'pipe', 'ignore'] })
  let out = ''
  child.stdout.setEncoding('utf8').on('data', (c) => {
    out += c
  })
  const [code] = await once(child, 'close')
  assert.equal(code, 0)
  assert.equal(child.stderr, null)
  assert.equal(out, '')
})
