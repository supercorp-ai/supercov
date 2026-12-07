// `node:test` with `test` marking the test whose body is running (one at a time: the suite runs
// with --test-concurrency=1 and its tests are top-level and sequential).
import * as real from 'node:test'
import path from 'node:path'
export * from 'node:test'
const counts = new Map()
const note = (k) => globalThis.__sgNote?.(k)
function wrapped(name, opts, fn) {
  if (typeof opts === 'function') { fn = opts; opts = undefined }
  if (typeof name === 'function') { fn = name; name = fn.name }
  const file = path.relative(process.cwd(), process.argv[1] ?? '')
  const key = file + '\0' + name
  const n = counts.get(key) ?? 0
  counts.set(key, n + 1)
  const cur = { file, name: String(name), n, id: key + '\0' + n }
  const body = async (t, ...rest) => {
    if (t?.mock?.timers) {
      const en = t.mock.timers.enable.bind(t.mock.timers)
      t.mock.timers.enable = (...a) => { note('fake_timers'); return en(...a) }
    }
    globalThis.__sgCur = cur
    const t0 = performance.now()
    let ok = false
    try { const r = await fn(t, ...rest); ok = true; return r }
    finally {
      globalThis.__sgCur = null
      process.env.SG_CLASSIFY_LOG && (await import('node:fs')).appendFileSync(process.env.SG_CLASSIFY_LOG.replace(/\.jsonl$/, '.done.jsonl'),
        JSON.stringify({ file, test: cur.name, n, ok, ms: performance.now() - t0 }) + '\n')
    }
  }
  return opts === undefined ? real.test(name, body) : real.test(name, opts, body)
}
for (const k of Object.keys(real.test)) wrapped[k] = real.test[k]
for (const k of ['skip', 'todo', 'only']) wrapped[k] = (...a) => real.test[k](...a)
export { wrapped as test, wrapped as it, wrapped as default }
