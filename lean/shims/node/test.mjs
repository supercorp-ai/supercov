// node:test for programs run in Lean: tests register while the file loads; the harness then calls
// `__runTests`, which runs them one after another and returns what Node's reporter would report.
import { takeUncaught, setTimeout as primSetTimeout, clearTimeout as primClearTimeout, defineGlobal, getGlobal } from 'lean:prim'

// What a file registers, by suite: tests, suites and `before` hooks in order, and the hooks
// that run around each test of the suite (and of the suites inside it).
const newScope = () => ({ items: [], beforeEach: [], afterEach: [], after: [] })
const top = newScope()
let scope = top
const results = []
let current = null

function normalize(name, options, fn) {
  if (typeof name === 'function') return { name: name.name || '<anonymous>', options: {}, fn: name }
  if (typeof options === 'function') return { name, options: {}, fn: options }
  return { name, options: options === undefined ? {} : options, fn }
}

class MockFunctionContext {
  constructor(impl) {
    this.calls = []
    this.impl = impl
    this.original = impl
    // implementations for the next calls only, by call number
    this.once = new Map()
    // a method mock's: puts the original method back
    this.restoreMethod = undefined
  }
  mockImplementationOnce(impl, onCall) {
    this.once.set(onCall === undefined ? this.calls.length : onCall, impl)
  }
  restore() {
    if (this.restoreMethod !== undefined) this.restoreMethod()
    else this.impl = this.original
  }
  callCount() {
    return this.calls.length
  }
  mockImplementation(impl) {
    this.impl = impl
  }
  resetCalls() {
    this.calls = []
  }
}

// `t.mock.timers`: fake timers on a fake clock that only `tick` moves; the real loop's timers are
// untouched. Enabling defines the faked globals; resetting puts the previous ones back.
class FakeTimer {
  constructor(timers, id) {
    this.timers = timers
    this.id = id
  }
  ref() {
    return this
  }
  unref() {
    return this
  }
  hasRef() {
    return true
  }
  refresh() {
    const entry = this.timers.queue.find((e) => e.id === this.id)
    if (entry !== undefined) entry.due = this.timers.now + entry.delay
    return this
  }
  close() {
    this.timers.clear(this)
    return this
  }
}

class MockTimers {
  constructor() {
    this.enabled = false
    this.queue = []
    this.nextId = 1
    this.now = 0
    this.saved = []
  }
  enable(options) {
    const apis = Array.isArray(options) ? options : options !== undefined && options.apis !== undefined ? options.apis : ['setInterval', 'clearInterval', 'setTimeout', 'clearTimeout', 'setImmediate', 'clearImmediate', 'Date']
    this.now = options !== undefined && options.now !== undefined ? Number(options.now) : 0
    this.enabled = true
    const self = this
    const fakes = {
      setTimeout: (fn, ms, ...args) => self.add(fn, ms, args, false),
      setInterval: (fn, ms, ...args) => self.add(fn, ms, args, true),
      setImmediate: (fn, ...args) => self.add(fn, 0, args, false),
      clearTimeout: (t) => self.clear(t),
      clearInterval: (t) => self.clear(t),
      clearImmediate: (t) => self.clear(t),
    }
    for (const api of apis) {
      if (api === 'Date') {
        // `Date.now` is a property of the `Date` global (a test may mock it the same way).
        const original = Date.now
        this.saved.push([() => (Date.now = original)])
        Date.now = () => self.now
        continue
      }
      this.saved.push([api, getGlobal(api)])
      defineGlobal(api, fakes[api])
      if (api === 'setTimeout') {
        this.saved.push(['clearTimeout', getGlobal('clearTimeout')])
        defineGlobal('clearTimeout', fakes.clearTimeout)
      }
      if (api === 'setInterval') {
        this.saved.push(['clearInterval', getGlobal('clearInterval')])
        defineGlobal('clearInterval', fakes.clearInterval)
      }
      if (api === 'setImmediate') {
        this.saved.push(['clearImmediate', getGlobal('clearImmediate')])
        defineGlobal('clearImmediate', fakes.clearImmediate)
      }
    }
  }
  add(fn, ms, args, repeat) {
    let delay = Number(ms)
    if (!(delay >= 1 && delay <= 2147483647)) delay = 1
    const id = this.nextId++
    this.queue.push({ id, fn, args, delay, due: this.now + delay, repeat })
    return new FakeTimer(this, id)
  }
  clear(t) {
    if (t === undefined || t === null) return
    const id = t instanceof FakeTimer ? t.id : Number(t)
    this.queue = this.queue.filter((e) => e.id !== id)
  }
  tick(ms) {
    const target = this.now + (ms === undefined ? 1 : ms)
    for (;;) {
      let next
      for (const e of this.queue) if (e.due <= target && (next === undefined || e.due < next.due || (e.due === next.due && e.id < next.id))) next = e
      if (next === undefined) break
      this.now = next.due
      if (next.repeat) next.due = this.now + next.delay
      else this.queue = this.queue.filter((e) => e !== next)
      next.fn(...next.args)
    }
    this.now = target
  }
  runAll() {
    for (let i = 0; i < 1000 && this.queue.length > 0; i++) {
      let next = this.queue[0]
      for (const e of this.queue) if (e.due < next.due || (e.due === next.due && e.id < next.id)) next = e
      this.tick(next.due - this.now)
    }
  }
  setTime(ms) {
    this.now = ms
  }
  reset() {
    if (!this.enabled) return
    for (const [name, value] of this.saved.reverse()) {
      if (typeof name === 'function') name()
      else defineGlobal(name, value)
    }
    this.saved = []
    this.queue = []
    this.enabled = false
  }
}

class MockTracker {
  constructor() {
    this.restores = []
    this.timers = new MockTimers()
  }
  fn(original, implementation) {
    const ctx = new MockFunctionContext(implementation === undefined ? original : implementation)
    ctx.original = original
    const f = function (...args) {
      let result
      const n = ctx.calls.length
      const impl = ctx.once.has(n) ? ctx.once.get(n) : ctx.impl
      ctx.once.delete(n)
      try {
        result = impl === undefined ? undefined : impl.apply(this, args)
      } catch (error) {
        ctx.calls.push({ arguments: args, error, result: undefined, this: this })
        throw error
      }
      ctx.calls.push({ arguments: args, result, error: undefined, this: this })
      return result
    }
    f.mock = ctx
    return f
  }
  method(object, name, implementation) {
    const original = object[name]
    const mocked = this.fn(original, implementation)
    object[name] = mocked
    const restore = () => {
      object[name] = original
    }
    mocked.mock.restoreMethod = restore
    this.restores.push(restore)
    return mocked
  }
  // Untranslated imports of `specifier` read these exports from now on (see `mockedExt?`).
  // A file the harness left unlinked for mocking is named `mock-file:<path>`.
  module(specifier, options) {
    const spec = String(specifier).startsWith('node:') ? String(specifier).slice(5) : String(specifier)
    const named = options !== undefined && options.namedExports !== undefined ? options.namedExports : {}
    const keys = []
    const set = (name, value) => {
      keys.push('mock:' + spec + '#' + name)
      defineGlobal('mock:' + spec + '#' + name, value)
    }
    const ns = {}
    for (const name of Object.keys(named)) {
      set(name, named[name])
      ns[name] = named[name]
    }
    if (options !== undefined && 'defaultExport' in options) {
      set('default', options.defaultExport)
      ns.default = options.defaultExport
    }
    set('*', ns)
    let restored = false
    const restore = () => {
      if (restored) return
      restored = true
      for (const key of keys) defineGlobal(key, undefined)
    }
    this.restores.push(restore)
    return { restore }
  }
  restoreAll() {
    for (const restore of this.restores.reverse()) restore()
    this.restores = []
    this.timers.reset()
  }
  reset() {
    this.restoreAll()
  }
}

class TestContext {
  constructor(name, parent) {
    this.name = name
    this.parent = parent
    this.afters = []
    this.subtests = []
    this.diagnostics = []
    this.skipped = false
    this.todoed = false
    this.mock = new MockTracker()
  }
  after(fn) {
    this.afters.push(fn)
  }
  before(fn) {
    return fn(this)
  }
  diagnostic(message) {
    this.diagnostics.push(String(message))
  }
  skip() {
    this.skipped = true
  }
  todo() {
    this.todoed = true
  }
  plan() {}
  test(name, options, fn) {
    const t = normalize(name, options, fn)
    const run = runTest(t, this, this.depth + 1)
    this.subtests.push(run)
    return run
  }
}

function message(error) {
  if (error instanceof Error) return error.message
  return String(error)
}

async function withTimeout(promise, ms) {
  if (ms === undefined || ms === Infinity) return promise
  let timer
  const timeout = new Promise((_resolve, reject) => {
    timer = primSetTimeout(() => {
      const error = new Error(`test timed out after ${ms}ms`)
      error.code = 'ERR_TEST_FAILURE'
      reject(error)
    }, ms)
    timer.unref()
  })
  try {
    return await Promise.race([promise, timeout])
  } finally {
    primClearTimeout(timer)
  }
}

async function runTest(t, parent, depth, hooks = { beforeEach: [], afterEach: [] }) {
  const ctx = new TestContext(t.name, parent)
  ctx.depth = depth
  if (t.options.skip || t.options.todo || t.fn === undefined) {
    results.push({ name: t.name, nesting: depth, ok: true, skip: Boolean(t.options.skip), todo: Boolean(t.options.todo) })
    return
  }
  const outer = current
  current = ctx
  // real time the test took to evaluate, for the runs' cost breakdown (0 to the run's meaning)
  const started = __wallMs()
  let failure = null
  try {
    for (const each of hooks.beforeEach) await each(ctx)
    await withTimeout(Promise.resolve().then(() => t.fn(ctx)), t.options.timeout)
    await Promise.all(ctx.subtests)
  } catch (error) {
    failure = error
  }
  for (const each of hooks.afterEach) {
    try {
      await each(ctx)
    } catch (error) {
      if (failure === null) failure = error
    }
  }
  for (const after of ctx.afters.reverse()) {
    try {
      await after(ctx)
    } catch (error) {
      if (failure === null) failure = error
    }
  }
  ctx.mock.restoreAll()
  const uncaught = takeUncaught()
  if (failure === null && uncaught.length > 0) failure = uncaught[0]
  current = outer
  results.push({
    name: t.name,
    nesting: depth,
    ok: failure === null,
    error: failure === null ? undefined : message(failure),
    skip: ctx.skipped,
    todo: ctx.todoed,
    wall: __wallMs() - started,
  })
}

export function test(name, options, fn) {
  const t = normalize(name, options, fn)
  if (current !== null) return current.test(t.name, t.options, t.fn)
  scope.items.push(t)
  return Promise.resolve()
}

test.skip = (name, options, fn) => {
  const t = normalize(name, options, fn)
  return test(t.name, { ...t.options, skip: true }, t.fn)
}
test.todo = (name, options, fn) => {
  const t = normalize(name, options, fn)
  return test(t.name, { ...t.options, todo: true }, t.fn)
}
test.only = test

export const it = test
export const mock = new MockTracker()

export function before(fn) {
  scope.items.push({ name: '<before>', options: {}, fn, hook: true })
}

export function after(fn) {
  scope.after.push(fn)
}

export function beforeEach(fn) {
  scope.beforeEach.push(fn)
}

export function afterEach(fn) {
  scope.afterEach.push(fn)
}

// A suite's callback runs while the file registers, collecting its tests.
export function describe(name, options, fn) {
  const t = normalize(name, options, fn)
  const inner = newScope()
  scope.items.push({ name: t.name, options: t.options, suite: inner })
  const outer = scope
  scope = inner
  try {
    if (t.fn !== undefined) t.fn()
  } finally {
    scope = outer
  }
  return Promise.resolve()
}
export const suite = describe

// node:test's `test` carries the module's other exports as properties (`test.before(…)`).
test.test = test
test.it = test
test.describe = describe
test.suite = describe
test.before = before
test.after = after
test.beforeEach = beforeEach
test.afterEach = afterEach
test.mock = mock

// The top-level tests a backtest reruns (`__testNames()`: their names, one per line), as Node's
// --test-name-pattern selects them; all when unset. `__reachStart` and `__reachEnd` record the
// translated functions each top-level test reaches (for selecting tests by what changed); both do
// nothing to the run.
const testNames = __testNames()
const selectedNames = typeof testNames === 'string' ? new Set(testNames.split('\n')) : null
const selected = (name) => selectedNames === null || selectedNames.has(name)

// A scope's items in order, including those registered while it runs. `fileDone`: the top
// scope of a file that awaits at its top level, whose later tests run once its code finished.
async function runScope(s, depth, outerHooks, fileDone) {
  const hooks = {
    beforeEach: [...outerHooks.beforeEach, ...s.beforeEach],
    afterEach: [...s.afterEach, ...outerHooks.afterEach],
  }
  let i = 0
  const runItems = async () => {
    for (; i < s.items.length; i++) {
      const t = s.items[i]
      if (t.hook) await t.fn()
      else if (depth === 0 && !selected(t.name)) continue
      else if (t.suite !== undefined) {
        if (t.options.skip || t.options.todo) continue
        if (depth === 0) __reachStart()
        await runScope(t.suite, depth + 1, hooks)
        if (depth === 0) __reachEnd(t.name)
      } else {
        if (depth === 0) __reachStart()
        await runTest(t, null, depth, hooks)
        if (depth === 0) __reachEnd(t.name)
      }
    }
  }
  await runItems()
  if (fileDone !== undefined) {
    await fileDone
    await runItems()
  }
  for (const fn of s.after) await fn()
}

export async function __runTests() {
  await runScope(top, 0, { beforeEach: [], afterEach: [] })
  return results
}

// A file that awaits at its top level: its tests start at once, as Node starts them, and those
// it registers after an await run once its code finished.
export async function __runTestsAfter(fileDone) {
  await runScope(top, 0, { beforeEach: [], afterEach: [] }, fileDone)
  return results
}

// The test running now, by its name and its parents' (`a > b`), or `undefined`.
export function __current() {
  const names = []
  for (let c = current; c !== null && c !== undefined; c = c.parent) names.unshift(c.name)
  return names.length === 0 ? undefined : names.join(' > ')
}

export function __results() {
  return results
}

export default test
