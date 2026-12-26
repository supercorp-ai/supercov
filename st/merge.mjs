// node merge.mjs <dir of .cpuprofile files> <runs per file> <min ms> <depth>: one call tree of all, ms per process.
import { readdirSync, readFileSync } from "node:fs";
const [dir, processes, min, depth] = [process.argv[2], Number(process.argv[3]), Number(process.argv[4]), Number(process.argv[5])];
const name = (f) => { const file = f.url.split("/").at(-1); return `${f.functionName || `(anonymous:${f.lineNumber + 1})`} ${f.url.startsWith("node:") ? f.url : file}`; };
const root = { children: new Map(), self: 0, total: 0 }; const self = new Map(), inclusive = new Map(), kinds = new Map();
const kind = (f) => f.functionName.startsWith("(") ? f.functionName : f.url.startsWith("node:") ? "Node's own" : /\/\.supercov\/node_modules\//.test(f.url) ? "Supercov's" : f.url === "" ? "no file" : "the project's";
for (const file of readdirSync(dir)) {
  if (!file.endsWith(".cpuprofile")) continue;
  const p = JSON.parse(readFileSync(`${dir}/${file}`, "utf8")); const byId = new Map(p.nodes.map((n) => [n.id, n])); const time = new Map();
  p.samples.forEach((s, i) => time.set(s, (time.get(s) ?? 0) + p.timeDeltas[i] / 1000));
  const walk = (n, into, above) => {
    const key = name(n.callFrame); let at = into.children.get(key); if (!at) into.children.set(key, at = { children: new Map(), self: 0, total: 0 });
    const own = time.get(n.id) ?? 0; let total = own; at.self += own; const first = !above.has(key); if (first) above.add(key);
    self.set(key, (self.get(key) ?? 0) + own); const k = kind(n.callFrame); kinds.set(k, (kinds.get(k) ?? 0) + own);
    for (const c of n.children ?? []) total += walk(byId.get(c), at, above);
    at.total += total; if (first) { above.delete(key); inclusive.set(key, (inclusive.get(key) ?? 0) + total); } return total;
  };
  walk(p.nodes[0], root, new Set());
}
const ms = (v) => (v / processes).toFixed(2).padStart(7);
console.log("by whose code:"); for (const [k, v] of [...kinds].sort((a, b) => b[1] - a[1])) console.log(ms(v), k);
console.log("\nself, all functions:"); for (const [k, v] of [...self].sort((a, b) => b[1] - a[1]).slice(0, 260)) console.log(ms(v), k);
console.log("\ntree (total, self):");
const show = (at, level) => { for (const [k, c] of [...at.children].sort((a, b) => b[1].total - a[1].total)) { if (c.total / processes < min || level > depth) continue; console.log(`${ms(c.total)} ${ms(c.self)} ${"  ".repeat(level)}${k}`); show(c, level + 1); } };
show(root, 0);
