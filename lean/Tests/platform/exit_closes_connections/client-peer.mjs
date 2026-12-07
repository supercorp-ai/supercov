// Opens a connection to the port in argv[3] and holds it: `fetch` (a streamed response), `http`
// (http.get) or `net` (a raw socket). Prints `open` once connected, then waits to be killed.
import { get } from 'node:http'
import { connect } from 'node:net'
const [, , kind, port] = process.argv
setInterval(() => {}, 1 << 30)
if (kind === 'fetch') {
  const res = await fetch(`http://127.0.0.1:${port}/`)
  res.body.getReader().read()
  process.stdout.write('open\n')
} else if (kind === 'http') {
  get(`http://127.0.0.1:${port}/`, (res) => {
    res.resume()
    process.stdout.write('open\n')
  })
} else {
  const socket = connect(Number(port), '127.0.0.1', () => process.stdout.write('open\n'))
  socket.on('data', () => {})
}
