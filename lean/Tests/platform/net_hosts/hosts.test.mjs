import { test } from 'node:test'
import assert from 'node:assert/strict'
import net from 'node:net'
import os from 'node:os'
import { once } from 'node:events'

const lan = Object.values(os.networkInterfaces())
  .flat()
  .find((a) => a?.family === 'IPv4' && !a.internal)?.address

const serve = async (host) => {
  const seen = []
  const server = net.createServer((socket) => {
    seen.push([socket.remoteAddress, socket.localAddress])
    socket.end()
  })
  server.listen(0, host)
  await once(server, 'listening')
  return { server, port: server.address().port, seen }
}

const connects = (host, port) =>
  new Promise((resolve) => {
    const socket = net.connect(port, host)
    socket.once('connect', () => {
      socket.destroy()
      resolve(true)
    })
    socket.once('error', () => resolve(false))
  })

test('a server bound to one loopback address is reachable only through it', async () => {
  const results = {}
  for (const bound of ['127.0.0.1', '::1', '0.0.0.0', '::']) {
    const { server, port } = await serve(bound)
    results[bound] = [await connects('127.0.0.1', port), await connects('::1', port), await connects('localhost', port)]
    server.close()
  }
  assert.deepEqual(results, {
    '127.0.0.1': [true, false, true],
    '::1': [false, true, true],
    '0.0.0.0': [true, false, true],
    '::': [true, true, true],
  })
})

test("a connection through this machine's own address arrives from it, at it", { skip: lan === undefined }, async () => {
  const results = {}
  for (const bound of ['127.0.0.1', '0.0.0.0', '::', lan]) {
    const { server, port, seen } = await serve(bound)
    const reached = await connects(lan, port)
    await new Promise((r) => setTimeout(r, 20))
    results[bound === lan ? 'lan' : bound] = [reached, seen.flat().map((a) => a.replace(lan, 'LAN'))]
    server.close()
  }
  assert.deepEqual(results, {
    '127.0.0.1': [false, []],
    '0.0.0.0': [true, ['LAN', 'LAN']],
    '::': [true, ['::ffff:LAN', '::ffff:LAN']],
    lan: [true, ['LAN', 'LAN']],
  })
})
