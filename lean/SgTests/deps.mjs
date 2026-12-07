// Function-level dependency hashes of the theorems.
//
// A theorem's run reaches a set of translated functions (the screen's `calls`: ids in its test
// file's own program) and evaluates a set of modules (`modules`). Its dependencies are the fingerprints of those
// functions' generated Lean and of those modules' top-level code (the translator's `fid_hashes`
// and `init_shape_hash`: normalised so that renumbering and moved code do not change them, nested
// functions by their own fingerprint, other modules' bindings by name). Given the same model
// (JsLean) and the same fingerprints, the run is the same, so the theorem needs no re-check.
//
//   node deps.mjs record <gen.jsonl> <screen.jsonl> <routes.jsonl>  > deps.jsonl
//     one line per theorem: {file, i, theorem, modules: {path: init_shape_hash}, functions: {path: [hash…]}}
//   node deps.mjs affected <deps.jsonl> <gen.jsonl at another revision>
//     one line per theorem: {file, i, theorem, affected, why}  (why: the first changed dependency)
import fs from 'node:fs'

const lines = (f) => fs.readFileSync(f, 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l))
const modulesOf = (gen) => lines(gen).filter((r) => r.module !== undefined)

function record(genF, screenF, routesF) {
  // each test file is its own program: the screen's ids index that program's modules
  const progs = new Map()
  for (const m of modulesOf(genF)) (progs.get(m.program) ?? progs.set(m.program, []).get(m.program)).push(m)
  const screen = new Map(lines(screenF).filter((r) => r.i !== undefined).map((r) => [r.file + '\0' + r.i, r]))
  for (const r of lines(routesF)) {
    if (r.route === 'not') continue
    const s = screen.get(r.file + '\0' + r.i)
    if (!s?.calls) continue
    const mods = progs.get(r.file)
    const byGfid = (g) => {
      let lo = 0
      for (let k = 0; k < mods.length; k++) if (mods[k].base <= g) lo = k
      return mods[lo]
    }
    const modules = {}
    for (const m of s.modules) modules[mods[m].module] = mods[m].init_shape_hash
    const functions = {}
    for (const g of s.calls) {
      const m = byGfid(g)
      ;(functions[m.module] ??= new Set()).add(m.fid_hashes[g - m.base])
    }
    for (const k in functions) functions[k] = [...functions[k]].sort()
    console.log(JSON.stringify({ file: r.file, i: r.i, theorem: r.theorem, modules, functions }))
  }
}

function affected(depsF, genF) {
  const now = new Map(modulesOf(genF).map((m) => [m.module, { init: m.init_shape_hash, fns: new Set(m.fid_hashes) }]))
  for (const d of lines(depsF)) {
    let why = null
    for (const [p, h] of Object.entries(d.modules)) {
      const m = now.get(p)
      if (!m) { why = `module ${p} gone`; break }
      if (m.init !== h) { why = `top-level code of ${p}`; break }
    }
    if (!why)
      for (const [p, hs] of Object.entries(d.functions)) {
        const m = now.get(p)
        const miss = m ? hs.filter((h) => !m.fns.has(h)) : hs
        if (miss.length) { why = `${miss.length} function(s) of ${p}`; break }
      }
    console.log(JSON.stringify({ file: d.file, i: d.i, theorem: d.theorem, affected: why !== null, why }))
  }
}

const [cmd, ...a] = process.argv.slice(2)
if (cmd === 'record') record(...a)
else if (cmd === 'affected') affected(...a)
else { console.error('usage: deps.mjs record|affected …'); process.exit(2) }
