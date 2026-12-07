// Spawns a peer with its stdio inherited. Mode `wait`: echo-peer, exiting with its code. Mode
// `early`: tick-peer, exiting after 20 ms while the peer goes on writing to the inherited pipe.
// Mode `read`: echo-peer, exiting after 20 ms while the peer reads the inherited stdin.
import { spawn } from 'node:child_process'
const mode = process.argv[2]
const file = mode === 'early' ? './tick-peer.mjs' : './echo-peer.mjs'
const peer = spawn(process.execPath, [new URL(file, import.meta.url).pathname], { stdio: 'inherit' })
process.stdout.write(`wrapper ${process.pid} peer ${peer.pid}\n`)
if (mode === 'wait') peer.on('exit', (code) => process.exit(code ?? 1))
else setTimeout(() => process.exit(0), 20)
