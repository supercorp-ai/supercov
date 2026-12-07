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

const crash = async (mode) => {
  const child = spawn('node', ['crash-peer.mjs', mode])
  let out = ''
  let err = ''
  child.stdout.setEncoding('utf8').on('data', (c) => {
    out += c
  })
  child.stderr.setEncoding('utf8').on('data', (c) => {
    err += c
  })
  const [code, signal] = await once(child, 'close')
  return { code, signal, out, err }
}

test('a child dies of an exception its timer threw: exit code 1, the error on its stderr', async () => {
  const r = await crash('throw')
  assert.equal(r.code, 1)
  assert.equal(r.signal, null)
  assert.ok(r.err.includes('TypeError: boom\n'))
  assert.equal(r.out, '')
})

test('an uncaughtException listener sees the exception instead', async () => {
  const r = await crash('survive')
  assert.equal(r.code, 4)
  assert.equal(r.out, 'caught later')
  assert.ok(!r.err.includes('Error'))
})

test('listening on an address the machine lacks: an unhandled error event ends the child', async () => {
  const r = await crash('listen')
  assert.equal(r.code, 1)
  assert.ok(r.err.includes("throw er; // Unhandled 'error' event"))
  assert.match(r.err, /^Error: listen EADDRNOTAVAIL: address not available 10\.255\.255\.1$/m)
})

test('a child that exited runs nothing more, whatever reaches it after', async (t) => {
  const { createServer } = await import('node:http')
  let res
  const server = createServer((req, r) => {
    res = r
    r.writeHead(200, { 'content-type': 'text/plain' })
    r.flushHeaders()
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  t.after(() => server.close())
  const child = spawn('node', ['exited-reader.mjs', String(server.address().port)], { stdio: 'pipe' })
  let out = ''
  child.stdout.setEncoding('utf8').on('data', (c) => {
    out += c
  })
  const [code] = await once(child, 'close')
  res.end('body')
  await new Promise((resolve) => setTimeout(resolve, 50))
  assert.equal(code, 0)
  assert.equal(out, 'headers ')
})
