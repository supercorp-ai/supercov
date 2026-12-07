// Calls process.exit in the way its first argument names; nothing after the call may run.
import { createServer } from 'node:net'

const mode = process.argv[2]
if (mode === 'start') {
  // while its module is evaluated: a catch around the call does not see it, and the port it
  // would listen on after stays free
  process.stdout.write('before ')
  try {
    process.exit(4)
  } catch {
    process.stdout.write('caught ')
  }
  process.stdout.write('after ')
  createServer().listen(Number(process.argv[3]))
}
if (mode === 'later') {
  // in a continuation: neither the timer nor the microtask it queued runs
  await Promise.resolve()
  setTimeout(() => process.stdout.write('timer '), 0)
  queueMicrotask(() => process.stdout.write('microtask '))
  process.stdout.write('before ')
  process.exit(5)
  process.stdout.write('after ')
}
if (mode === 'data') {
  // in the first of two listeners of a delivery: the second does not run
  process.stdin.setEncoding('utf8')
  process.stdin.on('data', (chunk) => {
    process.stdout.write(`got ${chunk} `)
    if (chunk.includes('stop')) {
      process.exit(6)
      process.stdout.write('after ')
    }
  })
  process.stdin.on('data', () => process.stdout.write('second '))
}
if (mode === 'unbound') {
  // process functions taken off the object still work (a library's platform shim does this)
  const { exit, cwd, nextTick } = process
  nextTick(() => {
    process.stdout.write(`${cwd() === process.cwd()} `)
    exit(7)
  })
}
