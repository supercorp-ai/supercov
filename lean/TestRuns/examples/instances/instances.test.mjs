// Spawned `node child.mjs` processes: each its own module state, argv, stdin and stdout; exit
// codes and signal handlers reach the parent.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { next } from './counter.mjs'

const start = (name) => {
  const child = spawn(process.execPath, ['child.mjs', name], { stdio: 'pipe' })
  const out = []
  const err = []
  child.stdout.setEncoding('utf8').on('data', (c) => out.push(c))
  child.stderr.setEncoding('utf8').on('data', (c) => err.push(c))
  const exited = new Promise((resolve) => child.on('exit', (code, signal) => resolve([code, signal])))
  const until = async (text) => {
    for (let i = 0; i < 200 && !out.join('').includes(text); i++) await new Promise((r) => setTimeout(r, 10))
  }
  return { child, out, err, exited, until }
}

test('two children count apart, and apart from the parent', async () => {
  const a = start('a')
  const b = start('b')
  await a.until('ready a')
  await b.until('ready b')
  a.child.stdin.write('x\ny\n')
  b.child.stdin.write('z\n')
  await a.until('a 2 y')
  await b.until('b 1 z')
  assert.equal(next(), 1)
  a.child.stdin.write('quit\n')
  b.child.kill('SIGTERM')
  assert.deepEqual(await a.exited, [3, null])
  assert.deepEqual(await b.exited, [0, null])
  assert.equal(a.out.join(''), 'ready a\na 1 x\na 2 y\n')
  assert.equal(b.out.join(''), 'ready b\nb 1 z\n')
  assert.equal(b.err.join(''), 'bye b\n')
})
