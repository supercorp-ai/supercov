// cross-spawn 7 for programs run in Lean. Off Windows it is child_process.spawn of the command,
// its arguments copied and its options copied (no shebang or cmd.exe handling, no ENOENT hook).
import { spawn as cpSpawn, spawnSync as cpSpawnSync } from 'node:child_process'
import { outside } from 'lean:prim'

function parse(command, args, options) {
  if (process.platform === 'win32') outside('cross-spawn on Windows')
  if (args && !Array.isArray(args)) {
    options = args
    args = null
  }
  return { command, args: args ? args.slice(0) : [], options: Object.assign({}, options) }
}

function spawn(command, args, options) {
  const parsed = parse(command, args, options)
  return cpSpawn(parsed.command, parsed.args, parsed.options)
}

function spawnSync(command, args, options) {
  const parsed = parse(command, args, options)
  return cpSpawnSync(parsed.command, parsed.args, parsed.options)
}

spawn.spawn = spawn
spawn.sync = spawnSync
export { spawn, spawnSync as sync }
export default spawn
