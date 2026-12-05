// Differential check of JsLean's regular expressions against this Node:
//   cd lean/RegexTests && lake build && node run.mjs [--test262 DIR] [--fuzz N] [--seed S] [--show N]
// DIR is a test262 checkout's `test` directory; harvesting its regex literals needs the TypeScript
// module (set TYPESCRIPT to its path when it is not installed here). Writes cases and both sides'
// results under out/, prints agree/differ/unsup per group, exits 1 on any difference.
import fs from 'node:fs'
import path from 'node:path'
import { execFileSync } from 'node:child_process'
import { allCases } from './cases.mjs'
import { runCase } from './node-ref.mjs'

const argv = process.argv.slice(2)
const opt = (k, d) => { const i = argv.indexOf(k); return i >= 0 ? argv[i + 1] : d }
const here = import.meta.dirname
const out = path.join(here, 'out')
fs.mkdirSync(out, { recursive: true })

const cases = [...allCases({ t262: opt('--test262'), fuzzCount: +opt('--fuzz', 3000), seed: +opt('--seed', 262) })]
fs.writeFileSync(path.join(out, 'cases.jsonl'), cases.map((c) => JSON.stringify(c)).join('\n') + '\n')
const node = cases.map((c) => runCase(c))
const exe = path.join(here, '.lake/build/bin/regex-diff')
const leanOut = execFileSync(exe, [path.join(out, 'cases.jsonl')], { maxBuffer: 1 << 30 }).toString()
fs.writeFileSync(path.join(out, 'lean.jsonl'), leanOut)
const lean = new Map()
for (const line of leanOut.split('\n')) if (line) { const j = JSON.parse(line); lean.set(j.id, j) }

const tally = {}, whys = {}, diffs = []
for (let i = 0; i < cases.length; i++) {
  const c = cases[i], l = lean.get(c.id)
  const t = (tally[c.g] ??= { agree: 0, differ: 0, unsup: 0 })
  if (!l) { t.differ++; diffs.push({ c, node: node[i], lean: 'missing' }); continue }
  if ('unsup' in l) { t.unsup++; whys[l.unsup] = (whys[l.unsup] ?? 0) + 1; continue }
  const lt = JSON.stringify(l.r)
  const nt = JSON.stringify(JSON.parse(node[i]))
  if (lt === nt) t.agree++
  else { t.differ++; diffs.push({ c, node: nt, lean: lt }) }
}
const show = +opt('--show', 15)
for (const d of diffs.slice(0, show)) {
  const { c } = d
  console.log(`DIFF #${c.id} [${c.g}${c.where ? ' ' + c.where : ''}] /${c.p}/${c.f} ${c.op} s=${JSON.stringify(String.fromCharCode(...(c.s ?? [])))}${c.r !== undefined ? ' r=' + JSON.stringify(Array.isArray(c.r) ? String.fromCharCode(...c.r) : c.r) : ''}${c.li !== undefined ? ' li=' + c.li : ''}${c.lim !== undefined ? ' lim=' + c.lim : ''}`)
  console.log('  node:', d.node.slice(0, 400))
  console.log('  lean:', d.lean.slice(0, 400))
}
fs.writeFileSync(path.join(out, 'diffs.jsonl'), diffs.map((d) => JSON.stringify(d)).join('\n') + '\n')
console.log('unsup reasons:', whys)
let all = { agree: 0, differ: 0, unsup: 0 }
for (const [g, t] of Object.entries(tally)) { console.log(g.padEnd(14), JSON.stringify(t)); for (const k in all) all[k] += t[k] }
console.log('total'.padEnd(14), JSON.stringify(all))
process.exitCode = all.differ ? 1 : 0
