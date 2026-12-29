// Installs cargo-nextest from its GitHub release beside Cargo's own programs.
// The archive is checked against the digest pinned here.
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { join } from 'node:path'
import { setTimeout as wait } from 'node:timers/promises'

const VERSION = '0.9.140'
const ARCHIVES = {
  'win32-x64': ['x86_64-pc-windows-msvc', 'b75c287b89df1fbfe033a98df058a94cd1f5119dab6ff56e4916e5a1597c7ac9'],
  'win32-arm64': ['aarch64-pc-windows-msvc', 'c1d88ca5dfa07367399e64be499ad867f62f29958156b356d54bef05581bfc1b'],
  'linux-x64': ['x86_64-unknown-linux-gnu', '4ee9aaa0d0171a985a5d0eb735b87355894c1c455972e9674fb9fdbd1387c9a3'],
  'linux-arm64': ['aarch64-unknown-linux-gnu', '8b3f4d4560b6b0f83774fecc6be07e47716dbad0eb0bb6c3890f478f4affe4b6'],
  'darwin-x64': ['universal-apple-darwin', '58e0a722f9444078fab447783f322acf15a2a771ba785b3fbbe8bacda31c3df9'],
  'darwin-arm64': ['universal-apple-darwin', '58e0a722f9444078fab447783f322acf15a2a771ba785b3fbbe8bacda31c3df9'],
}

const [target, expected] = ARCHIVES[`${process.platform}-${process.arch}`]
const name = `cargo-nextest-${VERSION}`
const url = `https://github.com/nextest-rs/nextest/releases/download/${name}/${name}-${target}.tar.gz`

async function download() {
  for (let attempt = 1; ; attempt += 1) {
    try {
      const response = await fetch(url, { signal: AbortSignal.timeout(120_000) })
      if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`)
      return Buffer.from(await response.arrayBuffer())
    } catch (error) {
      if (attempt === 5) throw error
      console.log(`attempt ${attempt} failed (${error.cause?.message ?? error.message}), trying again`)
      await wait(attempt * 10_000)
    }
  }
}

const archive = await download()
const digest = createHash('sha256').update(archive).digest('hex')
if (digest !== expected) throw new Error(`${url}: sha256 ${digest}, expected ${expected}`)
const directory = mkdtempSync(join(tmpdir(), 'nextest-'))
writeFileSync(join(directory, 'nextest.tar.gz'), archive)
const bin = join(process.env.CARGO_HOME ?? join(homedir(), '.cargo'), 'bin')
mkdirSync(bin, { recursive: true })
// Windows' own tar takes a drive's colon for a path's, as Git's does not.
const tar = process.platform === 'win32' ? join(process.env.SystemRoot, 'System32', 'tar.exe') : 'tar'
execFileSync(tar, ['-xzf', join(directory, 'nextest.tar.gz'), '-C', bin], { stdio: 'inherit' })
const cargoNextest = join(bin, process.platform === 'win32' ? 'cargo-nextest.exe' : 'cargo-nextest')
console.log(execFileSync(cargoNextest, ['nextest', '--version'], { encoding: 'utf8' }))
