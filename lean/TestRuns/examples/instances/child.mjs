// A child script: answers each stdin line with its name, a per-process counter and the line;
// exits 3 on "quit", and 0 on SIGTERM after saying goodbye.
import { next } from './counter.mjs'

const name = process.argv[2]
process.stdout.write(`ready ${name}\n`)
let buffered = ''
process.stdin.setEncoding('utf8')
process.stdin.on('data', (chunk) => {
  buffered += chunk
  let i
  while ((i = buffered.indexOf('\n')) >= 0) {
    const line = buffered.slice(0, i)
    buffered = buffered.slice(i + 1)
    if (line === 'quit') process.exit(3)
    else process.stdout.write(`${name} ${next()} ${line}\n`)
  }
})
process.on('SIGTERM', () => {
  process.stderr.write(`bye ${name}\n`)
  process.exit(0)
})
