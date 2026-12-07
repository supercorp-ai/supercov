import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const peer = join(process.cwd(), 'report-peer.mjs')

async function report(child) {
  let out = ''
  child.stdout.setEncoding('utf8').on('data', (c) => {
    out += c
  })
  const [code] = await once(child, 'close')
  assert.equal(code, 0)
  return JSON.parse(out)
}

test('a child with no env option inherits the parent environment', async () => {
  process.env.SPAWN_X = 'from-parent'
  const r = await report(spawn('node', [peer]))
  assert.equal(r.x, 'from-parent')
  const own = await report(spawn(process.execPath, [peer], { env: { SPAWN_X: 'own' } }))
  assert.equal(own.x, 'own')
  delete process.env.SPAWN_X
})

test('a child runs in its cwd option', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'spawn-cwd-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const r = await report(spawn('node', [peer, 'a'], { cwd: dir }))
  assert.deepEqual(r.argv, ['a'])
  assert.equal(r.cwd, realpathSync(dir))
  const here = await report(spawn('node', [peer]))
  assert.equal(here.cwd, process.cwd())
})

test('a launcher script on PATH runs its program with the arguments as written', async (t) => {
  const bin = mkdtempSync(join(tmpdir(), 'spawn-bin-'))
  t.after(() => rmSync(bin, { recursive: true, force: true }))
  writeFileSync(join(bin, 'launch'), `#!/bin/sh\nexec "${process.execPath}" "${peer}" "$@"\n`, { mode: 0o755 })
  const argv = ['a b', '"quoted"', '$HOME', '*']
  const r = await report(spawn('launch', argv, { env: { ...process.env, PATH: `${bin}:${process.env.PATH}` } }))
  assert.deepEqual(r.argv, argv)
})

test('a shell line expands $NAME and ${NAME} inside double quotes', async () => {
  const child = spawn(`node "${peer}" "$SPAWN_V" "\${SPAWN_UNSET}x" "a $SPAWN_V b"`, {
    shell: true,
    env: { ...process.env, SPAWN_V: 'v $HOME' },
  })
  const r = await report(child)
  assert.deepEqual(r.argv, ['v $HOME', 'x', 'a v $HOME b'])
})

async function stdinEvents(stdin) {
  const child = spawn(process.execPath, [join(process.cwd(), 'stdin-peer.mjs')], { stdio: [stdin, 'pipe', 'inherit'] })
  if (stdin === 'pipe') child.stdin.end()
  let out = ''
  child.stdout.setEncoding('utf8').on('data', (c) => {
    out += c
  })
  await once(child, 'close')
  return JSON.parse(out)
}

test("an ignored stdin (/dev/null) ends and never closes; a piped stdin closes after its end", async () => {
  assert.deepEqual(await stdinEvents('ignore'), ['end'])
  assert.deepEqual(await stdinEvents('pipe'), ['end', 'close'])
})
