import { test } from 'node:test'
import assert from 'node:assert/strict'
import http from 'node:http'
import { once } from 'node:events'
import { setTimeout as delay } from 'node:timers/promises'

const get = (port, agent) =>
  new Promise((resolve, reject) => {
    const req = http.get({ host: '127.0.0.1', port, path: '/', agent }, (res) => {
      let body = ''
      res.setEncoding('utf8').on('data', (c) => (body += c))
      res.on('end', () => resolve([req.reusedSocket, body]))
    })
    req.on('error', reject)
  })

test("a keep-alive agent reuses an idle connection unless the server's keepAliveTimeout hint is too short", async () => {
  const server = http.createServer((req, res) => res.end('ok'))
  server.keepAliveTimeout = 2000
  server.listen(0)
  await once(server, 'listening')
  const { port } = server.address()
  const agent = new http.Agent({ keepAlive: true, maxSockets: 1 })
  const seen = [await get(port, agent)]
  await delay(500)
  seen.push(await get(port, agent))
  await delay(1500)
  seen.push(await get(port, agent))
  server.keepAliveTimeout = 65000
  await delay(1500)
  seen.push(await get(port, agent))
  // a timeout under two seconds hints at most 1, less the agent's 1 s buffer: not kept
  server.keepAliveTimeout = 1900
  await delay(10)
  seen.push(await get(port, agent))
  await delay(10)
  seen.push(await get(port, agent))
  server.keepAliveTimeout = 65000
  agent.destroy()
  seen.push(await get(port, agent))
  const plain = new http.Agent()
  seen.push(await get(port, plain))
  seen.push(await get(port, plain))
  agent.destroy()
  plain.destroy()
  server.closeAllConnections()
  server.close()
  assert.deepEqual(seen, [[false, 'ok'], [true, 'ok'], [true, 'ok'], [true, 'ok'], [true, 'ok'], [false, 'ok'], [false, 'ok'], [false, 'ok'], [false, 'ok']])
})
