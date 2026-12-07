// The files a set of test files reach through relative imports (static and dynamic).
//   node closure.mjs [--all] <root> <test file>…   → one path per line
// Without --all: the src/ files only. With --all: every reached file, the tests included (what
// gen.sh links per test file when SG_REACHED=1).
import fs from 'node:fs'
import path from 'node:path'
const argv = process.argv.slice(2)
const all = argv[0] === '--all'
const [repo, ...tests] = all ? argv.slice(1) : argv
const seen = new Set()
const re = /(?:from\s+|import\s*\(\s*|import\s+)['"](\.{1,2}\/[^'"]+)['"]/g
const visit = (rel) => {
  if (seen.has(rel)) return
  const abs = path.join(repo, rel)
  if (!fs.existsSync(abs)) return
  seen.add(rel)
  for (const m of fs.readFileSync(abs, 'utf8').matchAll(re)) {
    let t = path.normalize(path.join(path.dirname(rel), m[1])).replace(/\.js$/, '.ts')
    if (!t.endsWith('.ts')) t += '.ts'
    visit(t)
  }
}
for (const t of tests) visit(t)
for (const f of [...seen].filter((f) => all || f.startsWith('src/')).sort()) console.log(f)
