// Variable lifting: for each theorem's test, each constant its body uses (a string or number
// literal, all its occurrences together) lifted to a variable.
//
//   node lift.mjs <checkout with node_modules/typescript> <tests root> <routes.jsonl> <out dir>
//
// Per theorem and constant, a variant of the test file at <out dir>/tests/<base>.i<i>L<k>.test.ts:
// the constant's occurrences in that one test's body become `__sgL`, a parameter added to the
// test's function after its context (the harness passes the lifted value there:
// `outcomeLifted`). Every other test of the file stays as it is. One JSON line per variant:
//   {file, i, test, n, theorem, k, variant, kind: 'string'|'number', value, count}
// Left out: literals in types, property names, `import`s, and the test's own name.
import fs from 'node:fs'
import path from 'node:path'
import { createRequire } from 'node:module'

const [checkout, root, routesF, out] = process.argv.slice(2)
const ts = createRequire(path.join(checkout, 'package.json'))('typescript')
const routes = fs.readFileSync(routesF, 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l))

/** The n-th `test(name, fn)` call of the file, as its function node. */
function testFn(sf, name, n) {
  let seen = 0
  let found = null
  const visit = (node) => {
    if (found) return
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'test' &&
        node.arguments.length >= 2 && ts.isStringLiteralLike(node.arguments[0]) && node.arguments[0].text === name) {
      if (seen++ === n) { found = node.arguments[node.arguments.length - 1]; return }
    }
    ts.forEachChild(node, visit)
  }
  visit(sf)
  return found
}

/** The literals of `fn` that can stand for a variable, grouped by kind and value. */
function constants(fn) {
  const groups = new Map()
  const visit = (node) => {
    if (ts.isTypeNode(node) && !ts.isExpressionWithTypeArguments(node)) return
    if (ts.isImportDeclaration(node)) return
    let kind = null
    if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) kind = 'string'
    else if (ts.isNumericLiteral(node)) kind = 'number'
    if (kind) {
      const p = node.parent
      const isName = (ts.isPropertyAssignment(p) || ts.isPropertyDeclaration(p) || ts.isMethodDeclaration(p) ||
        ts.isPropertyAccessExpression(p) || ts.isEnumMember(p)) && p.name === node
      const inType = ts.isLiteralTypeNode(p)
      if (!isName && !inType) {
        const key = kind + '\0' + node.text
        if (!groups.has(key)) groups.set(key, { kind, value: node.text, nodes: [] })
        groups.get(key).nodes.push(node)
      }
      return
    }
    ts.forEachChild(node, visit)
  }
  ts.forEachChild(fn, visit)
  return [...groups.values()]
}

fs.mkdirSync(path.join(out, 'tests'), { recursive: true })
for (const r of routes) {
  if (r.route === 'not') continue
  const text = fs.readFileSync(path.join(root, r.file), 'utf8')
  const sf = ts.createSourceFile(r.file, text, ts.ScriptTarget.Latest, true)
  const fn = testFn(sf, r.test, r.n ?? 0)
  if (!fn) { console.error(`no test "${r.test}" in ${r.file}`); continue }
  constants(fn).forEach((g, k) => {
    const edits = g.nodes.map((node) => [node.getStart(sf), node.getEnd(), '__sgL'])
    const ps = fn.parameters
    if (ps.length === 0) edits.push([ps.pos, ps.pos, '__sgT: any, __sgL: any'])
    else if (ps.length === 1 && ts.isArrowFunction(fn) && text[ps.pos - 1] !== '(' && text.slice(ps.pos, ps[0].getStart(sf)).indexOf('(') < 0)
      edits.push([ps[0].getStart(sf), ps.end, `(${ps[0].getText(sf)}, __sgL: any)`])
    else if (ps.length === 1) edits.push([ps.end, ps.end, ', __sgL: any'])
    else return
    // apply from the end so earlier offsets stay valid
    let t = text
    for (const [a, b, x] of edits.sort((p, q) => q[0] - p[0])) t = t.slice(0, a) + x + t.slice(b)
    const base = path.basename(r.file, '.test.ts')
    const variant = path.join(path.dirname(r.file), `${base}.i${r.i}L${k}.test.ts`)
    fs.writeFileSync(path.join(out, variant), t)
    console.log(JSON.stringify({ file: r.file, i: r.i, test: r.test, n: r.n ?? 0, theorem: r.theorem, k, variant,
      kind: g.kind, value: g.value, count: g.nodes.length }))
  })
}
