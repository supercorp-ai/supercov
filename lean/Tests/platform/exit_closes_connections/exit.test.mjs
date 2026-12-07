import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { createServer as createNetServer } from 'node:net'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { join } from 'node:path'

const peer = join(process.cwd(), 'client-peer.mjs')

async function opened(child) {
  let out = ''
  child.stdout.setEncoding('utf8').on('data', (c) => (out += c))
  while (!out.includes('open')) await new Promise((r) => setTimeout(r, 10))
}

for (const kind of ['fetch', 'http']) {
  test(`a killed program's ${kind} request closes at the server`, async () => {
    const log = []
    const server = createServer((req, res) => {
      res.writeHead(200, { 'content-type': 'text/event-stream' })
      res.write('data: hello\n\n')
      req.on('close', () => log.push('request close'))
      res.on('close', () => log.push(`response close finished=${res.writableFinished}`))
    })
    await new Promise((r) => server.listen(0, '127.0.0.1', r))
    const child = spawn(process.execPath, [peer, kind, String(server.address().port)])
    await opened(child)
    child.kill('SIGKILL')
    await once(child, 'exit')
    while (log.length < 2) await new Promise((r) => setTimeout(r, 10))
    assert.deepEqual([...log].sort(), ['request close', 'response close finished=false'])
    server.close()
  })
}

test("a killed program's socket ends at the server", async () => {
  const log = []
  const server = createNetServer((socket) => {
    socket.on('end', () => log.push('end'))
    socket.on('close', () => log.push('close'))
    socket.on('error', (e) => log.push(`error ${e.code}`))
  })
  await new Promise((r) => server.listen(0, '127.0.0.1', r))
  const child = spawn(process.execPath, [peer, 'net', String(server.address().port)])
  await opened(child)
  child.kill('SIGKILL')
  await once(child, 'exit')
  while (!log.includes('close')) await new Promise((r) => setTimeout(r, 10))
  assert.deepEqual(log, ['end', 'close'])
  server.close()
})
