// `node:test` for translated test files: `test(...)` only records the test; the Lean harness
// (Theorems/Sg/Harness.lean) runs one recorded body and reads how it ended.
export const tests: any[] = []
const hooks: any[] = []

export function test(name: any, opts?: any, fn?: any) {
  if (typeof opts === 'function') {
    fn = opts
    opts = undefined
  }
  if (typeof name === 'function') {
    fn = name
    name = ''
  }
  tests.push({ name, fn, opts })
}
export const it = test
export function before(fn: any) {
  hooks.push(['before', fn])
}
export function after(fn: any) {
  hooks.push(['after', fn])
}
export function beforeEach(fn: any) {
  hooks.push(['beforeEach', fn])
}
export function afterEach(fn: any) {
  hooks.push(['afterEach', fn])
}
export function hookCount() {
  return hooks.length
}

// The context a body gets: what pure tests use of it. Anything else is not there (a call of it
// is an error, so the test is not converted rather than wrongly proved).
export function context(name: any) {
  const afters: any[] = []
  return {
    name,
    after: (fn: any) => {
      afters.push(fn)
    },
    diagnostic: (_m: any) => {},
    afters,
  }
}

export default test
