// From run.sh's logs, one line per test body that ran: its file, name, index among same-named
// tests of the file (tests made in a loop), whether it passed, its Node time, and the kinds of
// impure call it made. Pure = passed and made none.
//   node summarize.mjs <out dir> > tests.jsonl
import fs from 'node:fs'
const dir = process.argv[2]
const read = (f) => fs.readFileSync(`${dir}/${f}`, 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l))
const key = (r) => `${r.file}\0${r.test}\0${r.n}`
const kinds = new Map()
for (const r of read('impure.jsonl')) {
  const k = key(r)
  if (!kinds.has(k)) kinds.set(k, new Set())
  kinds.get(k).add(r.kind)
}
const rows = []
for (const r of read('impure.done.jsonl')) {
  const ks = [...(kinds.get(key(r)) ?? [])].sort()
  rows.push({ file: r.file, test: r.test, n: r.n, ok: r.ok, ms: Math.round(r.ms * 1000) / 1000, impure: ks, pure: r.ok && ks.length === 0 })
}
rows.sort((a, b) => (a.file < b.file ? -1 : a.file > b.file ? 1 : 0))
for (const r of rows) console.log(JSON.stringify(r))
const pure = rows.filter((r) => r.pure)
const count = (xs) => Object.entries(xs.reduce((m, x) => ((m[x] = (m[x] ?? 0) + 1), m), {})).sort((a, b) => b[1] - a[1])
console.error(`${rows.length} test bodies ran; ${pure.length} pure; ${rows.filter((r) => !r.ok).length} did not pass`)
console.error('impure kinds (tests):', JSON.stringify(count(rows.flatMap((r) => r.impure))))
console.error('pure by file:', JSON.stringify(count(pure.map((r) => r.file)).slice(0, 30)))
