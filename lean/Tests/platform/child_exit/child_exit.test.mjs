import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'

test('a child exits once its stdin ended and its timers ran', async () => {
  const child = spawn('node', ['echo-peer.mjs'], { stdio: 'pipe' })
  let out = ''
  child.stdout.setEncoding('utf8').on('data', (c) => {
    out += c
  })
  const closed = once(child, 'close')
  // a character's UTF-8 bytes split across writes
  const bytes = Buffer.from('hé 🌙\n')
  for (let i = 0; i < bytes.length; i++) child.stdin.write(bytes.subarray(i, i + 1))
  child.stdin.end()
  const [code] = await closed
  assert.equal(code, 3)
  assert.equal(out.replace(/></g, ''), '<hé 🌙\n>[late]')
})

test('a child with nothing to do exits at once', async () => {
  const child = spawn('node', ['idle-peer.mjs'], { stdio: 'pipe' })
  let out = ''
  child.stdout.setEncoding('utf8').on('data', (c) => {
    out += c
  })
  const [code] = await once(child, 'close')
  assert.equal(code, 0)
  assert.equal(out, 'started')
})

test('node -e runs its script: output, exit code and arguments', async () => {
  const child = spawn('node', ['-e', 'console.log(process.argv.slice(1).join("+"));process.exit(7)', 'a', 'b'])
  let out = ''
  child.stdout.setEncoding('utf8').on('data', (c) => {
    out += c
  })
  const [code] = await once(child, 'close')
  assert.equal(code, 7)
  assert.equal(out, 'a+b\n')
})

test('node -e with a timer that never ends runs until a signal stops it', async () => {
  const child = spawn('node', ['-e', 'setInterval(()=>{},1e9)'])
  const closed = once(child, 'close')
  setTimeout(() => child.kill('SIGTERM'), 50)
  const [code, signal] = await closed
  assert.equal(code, null)
  assert.equal(signal, 'SIGTERM')
})
