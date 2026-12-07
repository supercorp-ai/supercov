import { test } from 'node:test'
import assert from 'node:assert/strict'
import http from 'node:http'
import { createHash } from 'node:crypto'

// Node's global WebSocket against a server answering the upgrade by hand: the handshake it
// sends, a text message each way, and the server's close. (What the server reads is kept apart:
// the model's client sees its socket close before the server reads the closing frame.)
test('global WebSocket: handshake, messages and close', async () => {
  const seen = []
  const got = []
  let ended
  const serverEnded = new Promise((resolve) => (ended = resolve))
  const server = http.createServer()
  server.on('upgrade', (req, socket) => {
    seen.push(['headers', req.rawHeaders.filter((_, i) => i % 2 === 0), req.headers['sec-websocket-protocol'], req.url])
    const accept = createHash('sha1').update(req.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64')
    socket.write(['HTTP/1.1 101 Switching Protocols', 'Upgrade: websocket', 'Connection: Upgrade', `Sec-WebSocket-Accept: ${accept}`, 'Sec-WebSocket-Protocol: mcp', '', ''].join('\r\n'))
    socket.write(Buffer.from([0x81, 2, 0x68, 0x69]))
    socket.on('data', (d) => {
      got.push([d[0], d.length])
      if (d[0] === 0x81) socket.write(Buffer.from([0x88, 5, 0x03, 0xe8, 0x62, 0x79, 0x65]))
      if (d[0] === 0x88) {
        socket.end()
        ended()
      }
    })
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  const { port } = server.address()
  const closed = await new Promise((resolve) => {
    const ws = new WebSocket(`ws://127.0.0.1:${port}/x?y=1`, 'mcp')
    seen.push(['ctor', ws.readyState, ws.protocol, ws.url])
    ws.onopen = () => {
      seen.push(['open', ws.readyState, ws.protocol])
      ws.send('hello')
    }
    ws.onmessage = (e) => seen.push(['message', typeof e.data, e.data, e.origin])
    ws.onclose = (e) => resolve([e.code, e.reason, e.wasClean, ws.readyState])
  })
  await serverEnded
  server.close()
  assert.deepEqual(got, [[0x81, 11], [0x88, 8]])
  assert.deepEqual(closed, [1000, 'bye', true, 3])
  assert.deepEqual(seen, [
    ['ctor', 0, '', `ws://127.0.0.1:${port}/x?y=1`],
    ['headers', ['host', 'connection', 'upgrade', 'sec-websocket-key', 'sec-websocket-version', 'sec-websocket-protocol',
      'sec-websocket-extensions', 'accept', 'accept-language', 'sec-fetch-mode', 'user-agent', 'pragma', 'cache-control',
      'accept-encoding'], 'mcp', '/x?y=1'],
    ['open', 1, 'mcp'],
    ['message', 'string', 'hi', `ws://127.0.0.1:${port}`],
  ])
})
