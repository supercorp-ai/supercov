// node:os for programs run in Lean: the facts Node reported on the machine of the run
// (TestRuns snapshots them before running the file, as `/__lean/os.json`).
import { readFile, outside } from 'lean:prim'

let facts
function fact(name) {
  if (facts === undefined) {
    const text = readFile('/__lean/os.json')
    if (text === undefined) outside(`os.${name} without a snapshot of the machine`)
    facts = JSON.parse(text)
  }
  if (!(name in facts)) outside(`os.${name}`)
  return facts[name]
}

export const EOL = '\n'
export const tmpdir = () => fact('tmpdir')
export const homedir = () => fact('homedir')
export const hostname = () => fact('hostname')
export const networkInterfaces = () => fact('networkInterfaces')
export const platform = () => fact('platform')
export const type = () => fact('type')
export const arch = () => fact('arch')
export const release = () => fact('release')
export const endianness = () => 'LE'
export function cpus() {
  outside('os.cpus')
}
export function availableParallelism() {
  outside('os.availableParallelism')
}
export default { EOL, tmpdir, homedir, hostname, networkInterfaces, platform, type, arch, release, endianness, cpus, availableParallelism }
