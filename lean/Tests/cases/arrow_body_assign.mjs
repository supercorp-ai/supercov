// An arrow whose expression body assigns its own parameters (bundlers' CommonJS interop helpers).
export function main(log) {
  const toESM = (mod, isNodeMode, target) => (target = mod != null ? { from: 'proto' } : {}, copy(isNodeMode || !mod || !mod.__esModule ? (target.default = mod, target) : target, mod))
  const copy = (to, from) => { for (const k of Object.keys(from || {})) if (!(k in to)) to[k] = from[k]; return to }
  log.push(toESM({ a: 1 }), toESM(null), toESM({ __esModule: true, b: 2 }, false))
  const counter = (n) => (n += 1, n * 2)
  let total = 0
  const add = (x) => (total += x, total)
  log.push([counter(3), add(2), add(5), total])
}
