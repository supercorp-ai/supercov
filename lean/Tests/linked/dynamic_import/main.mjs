// `import()` of a module in the program: a promise of its namespace, the same object each time.
import { loaded } from './later.mjs'
export async function main(log) {
  log.push(['before', loaded()])
  const m = await import('./later.mjs')
  log.push([typeof m, m.value, m.loaded()])
  const again = import('./later.mjs')
  log.push([again instanceof Promise, (await again) === m])
}
