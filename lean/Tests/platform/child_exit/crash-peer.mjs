// A child that dies of an exception, or survives it with an uncaughtException listener, or
// dies of an unhandled 'error' event (a server listening on an address the machine lacks).
import net from 'node:net'

const mode = process.argv[2]
if (mode === 'throw') setTimeout(() => { throw new TypeError('boom') }, 1)
if (mode === 'survive') {
  process.on('uncaughtException', (e) => {
    process.stdout.write('caught ' + e.message)
    process.exit(4)
  })
  setTimeout(() => { throw new Error('later') }, 1)
}
if (mode === 'listen') net.createServer().listen(0, '10.255.255.1')
