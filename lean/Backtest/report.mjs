// Joins the Lean backtest's per-commit check results with what the tests said.
//   node report.mjs <artifacts dir> '<commits json>'
// A commit is "cleared" when the Lean check needs nothing else: no source change, or every
// recorded call into the changed modules is `same` and none is `outside` or `model`. A cleared
// commit whose parent's tests fail on its code is a miss.
import fs from 'node:fs'
import path from 'node:path'

const [dir, commitsJson] = process.argv.slice(2)
const commits = JSON.parse(commitsJson)
const read = (p) => { try { return JSON.parse(fs.readFileSync(p, 'utf8')) } catch { return null } }
const checks = new Map(), truth = new Map()
for (const f of fs.readdirSync(path.join(dir, 'checks')).filter((f) => f.endsWith('.json'))) {
  const j = read(path.join(dir, 'checks', f)); if (j) checks.set(j.sha, j)
}
for (const d of fs.readdirSync(dir).filter((d) => d.startsWith('truth-'))) {
  for (const f of fs.readdirSync(path.join(dir, d))) { const j = read(path.join(dir, d, f)); if (j) truth.set(j.sha, j) }
}
const rows = []
const tally = { commits: 0, noSource: 0, cleared: 0, flagged: 0, outsideOnly: 0, unknown: 0, misses: 0, caught: 0, testSeconds: 0, clearedTestSeconds: 0 }
for (const c of commits) {
  const k = checks.get(c.sha), t = truth.get(c.sha)
  const s = k?.summary ?? {}
  const calls = s.calls ?? 0
  let verdict
  if (!k || s.error) verdict = 'unknown'
  else if (c.src === 0) verdict = 'no source change'
  else if ((s.changed ?? 0) > 0) verdict = 'changed'
  else if ((s.outside ?? 0) > 0 || (s.model ?? 0) > 0) verdict = 'needs a run'
  else if (calls === 0) verdict = 'no recorded calls'
  else verdict = 'cleared'
  const oldFail = t ? t.old_tests !== 0 : null
  tally.commits++
  if (verdict === 'no source change') tally.noSource++
  if (verdict === 'cleared') tally.cleared++
  if (verdict === 'changed') tally.flagged++
  if (verdict === 'needs a run' || verdict === 'no recorded calls') tally.outsideOnly++
  if (verdict === 'unknown') tally.unknown++
  const settled = verdict === 'cleared' || verdict === 'no source change'
  if (settled && oldFail) tally.misses++
  if (verdict === 'changed' && oldFail) tally.caught++
  if (t) { tally.testSeconds += t.own_s; if (settled) tally.clearedTestSeconds += t.own_s }
  rows.push(`| ${c.sha.slice(0, 7)} | ${c.src} | ${calls} | ${s.same ?? 0} | ${s.changed ?? 0} | ${s.outside ?? 0} | ${s.model ?? 0} | ${verdict} | ${k?.seconds ?? '?'} s | ${t ? (t.own === 0 ? 'pass' : 'FAIL') : '?'} (${t?.own_s ?? '?'} s) | ${t ? (t.old_tests === 0 ? 'pass' : 'FAIL') : '?'} |`)
}
console.log('## Lean backtest on supergateway\n')
console.log(`- ${tally.commits} commits: ${tally.noSource} without source changes, ${tally.cleared} cleared by the Lean check, ${tally.flagged} with changed behaviour, ${tally.outsideOnly} needing a real run, ${tally.unknown} unknown`)
console.log(`- settled without tests: ${tally.noSource + tally.cleared}/${tally.commits}; test time those commits needed: ${tally.clearedTestSeconds} s of ${tally.testSeconds} s`)
console.log(`- misses (settled, but the parent's tests fail on the new code): ${tally.misses}`)
console.log(`- flagged commits whose parent's tests also fail: ${tally.caught}\n`)
console.log('| Commit | src files | calls | same | changed | outside | model | verdict | check | own tests | old tests on new code |')
console.log('| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |')
for (const r of rows) console.log(r)
