import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { createServer } from 'node:net'

const run = async (args, input) => {
  const child = spawn('node', ['exit-peer.mjs', ...args], { stdio: 'pipe' })
  let out = ''
  child.stdout.setEncoding('utf8').on('data', (c) => {
    out += c
  })
  const closed = once(child, 'close')
  if (input !== undefined) child.stdin.write(input)
  const [code] = await closed
  return { code, out }
}

const freePort = async () => {
  const server = createServer().listen(0)
  await once(server, 'listening')
  const { port } = server.address()
  server.close()
  await once(server, 'close')
  return port
}

test('process.exit stops the program where it is called', async () => {
  const port = await freePort()
  const { code, out } = await run(['start', String(port)])
  assert.equal(code, 4)
  assert.equal(out, 'before ')
  const server = createServer().listen(port)
  await once(server, 'listening')
  server.close()
})

test('process.exit in a continuation: what it queued never runs', async () => {
  const { code, out } = await run(['later'])
  assert.equal(code, 5)
  assert.equal(out, 'before ')
})

test('process.exit in a listener: the listeners after it do not run', async () => {
  const { code, out } = await run(['data'], 'stop')
  assert.equal(code, 6)
  assert.equal(out, 'got stop ')
})

test('process.exit, cwd and nextTick work called on their own', async () => {
  const { code, out } = await run(['unbound'])
  assert.equal(code, 7)
  assert.equal(out, 'true ')
})
