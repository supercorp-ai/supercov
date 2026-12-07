// The src/ files a set of test files reach through relative imports (static and dynamic).
//   node closure.mjs <repo> <test file>…   → one path per line
import fs from 'node:fs'
import path from 'node:path'
const [repo, ...tests] = process.argv.slice(2)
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
for (const f of [...seen].filter((f) => f.startsWith('src/')).sort()) console.log(f)
