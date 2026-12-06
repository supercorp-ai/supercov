// node:process: the `process` global the globals shim defines.
import { process as p } from './globals.mjs'
export default p
export const env = p.env
export const argv = p.argv
export const platform = p.platform
export const pid = p.pid
export const exit = (code) => p.exit(code)
export const cwd = () => p.cwd()
export const nextTick = (fn, ...args) => p.nextTick(fn, ...args)
export const on = (event, listener) => p.on(event, listener)
export const off = (event, listener) => p.off(event, listener)
export const stdout = p.stdout
export const stderr = p.stderr
export const stdin = p.stdin
export const execPath = p.execPath
export const versions = p.versions
export const version = p.version
