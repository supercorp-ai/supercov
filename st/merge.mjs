// node merge.mjs <dir of .cpuprofile files> <processes> <min ms> <depth>: one call tree of all, ms per process, and what
// Supercov's code costs by function: its own time and that of Node's functions it calls, down to the next function of Supercov's.
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
const [dir, processes, min, depth] = [process.argv[2], Number(process.argv[3]), Number(process.argv[4]), Number(process.argv[5])];
const name = (f) => { const file = f.url.split("/").at(-1); return `${f.functionName || `(anonymous:${f.lineNumber + 1})`} ${f.url.startsWith("node:") ? f.url : file}`; };
const root = { children: new Map(), self: 0, total: 0 }; const byLine = new Map(); const self = new Map(), kinds = new Map(), of = new Map(), beside = new Map();
const kind = (f) => f.functionName.startsWith("(") ? f.functionName : f.url.startsWith("node:") ? "Node's own" : /\/\.supercov\/node_modules\//.test(f.url) ? "Supercov's" : f.url === "" ? "no file" : "the project's";
for (const file of readdirSync(dir)) {
  if (!file.endsWith(".cpuprofile")) continue;
  const p = JSON.parse(readFileSync(`${dir}/${file}`, "utf8")); const byId = new Map(p.nodes.map((n) => [n.id, n])); const time = new Map();
  p.samples.forEach((s, i) => time.set(s, (time.get(s) ?? 0) + p.timeDeltas[i] / 1000));
  const walk = (n, into, by) => {
    const key = name(n.callFrame); let at = into.children.get(key); if (!at) into.children.set(key, at = { children: new Map(), self: 0, total: 0 });
    const own = time.get(n.id) ?? 0; let total = own; at.self += own;
    const ticks = (n.positionTicks ?? []).reduce((all, { ticks }) => all + ticks, 0);
    if (ticks && kind(n.callFrame) === "Supercov's") for (const { line, ticks: here } of n.positionTicks) { const key2 = `${n.callFrame.url.split("/").at(-1)}:${line}`; const e = byLine.get(key2) ?? { ms: 0, of: name(n.callFrame) }; e.ms += own * here / ticks; byLine.set(key2, e); }
    self.set(key, (self.get(key) ?? 0) + own); const k = kind(n.callFrame); kinds.set(k, (kinds.get(k) ?? 0) + own);
    const mine = k === "Supercov's"; const nearest = mine ? key : k === "the project's" ? undefined : by;
    if (nearest !== undefined) { let e = of.get(nearest); if (!e) of.set(nearest, e = { own: 0, below: 0, what: new Map() }); if (mine) e.own += own; else { e.below += own; e.what.set(key, (e.what.get(key) ?? 0) + own); } }
    else beside.set(key, (beside.get(key) ?? 0) + own);
    for (const c of n.children ?? []) total += walk(byId.get(c), at, key.startsWith("callBody ") ? undefined : nearest);
    at.total += total; return total;
  };
  walk(p.nodes[0], root, undefined);
}
const ms = (v) => (v / processes).toFixed(3).padStart(8); const sorted = (m, f) => [...m].sort((a, b) => f(b[1]) - f(a[1]));
console.log("by whose code:"); for (const [k, v] of sorted(kinds, (v) => v)) console.log(ms(v), k);
let a = 0, b = 0; for (const e of of.values()) { a += e.own; b += e.below; }
console.log(`Supercov's functions: own ${ms(a)}, Node's called by them ${ms(b)}`);
console.log("\nby Supercov's function (all, own, of Node's below it):");
for (const [k, e] of sorted(of, (e) => e.own + e.below).slice(0, 170)) console.log(ms(e.own + e.below), ms(e.own), k, "|", sorted(e.what, (v) => v).slice(0, 5).map(([w, v]) => `${w.replace("node:internal/", "")} ${(v / processes).toFixed(2)}`).join(", "));
console.log("\nbeside Supercov's, self:"); for (const [k, v] of sorted(beside, (v) => v).slice(0, 200)) console.log(ms(v), k);
console.log("\nself, all functions:"); for (const [k, v] of sorted(self, (v) => v).slice(0, 200)) console.log(ms(v), k);
if (process.argv[6]) {
  const texts = new Map(); const text = (file) => { if (!texts.has(file)) { try { texts.set(file, readFileSync(`${process.argv[6]}/${file}`, "utf8").split("\n")); } catch { texts.set(file, []); } } return texts.get(file); };
  console.log("\nby line of Supercov's, own time:");
  for (const [k, e] of [...byLine].sort((a, b) => b[1].ms - a[1].ms).slice(0, 330)) { const [file, line] = k.split(":"); console.log(ms(e.ms), k.padEnd(24), e.of.split(" ")[0].slice(0, 30).padEnd(30), (text(file)[line - 1] ?? "").trim().slice(0, 130)); }
}
writeFileSync(`${dir}.self.json`, JSON.stringify([...self].map(([k, v]) => [k, v / processes])));
console.log("\ntree (total, self):");
const show = (at, level) => { for (const [k, c] of [...at.children].sort((x, y) => y[1].total - x[1].total)) { if (c.total / processes < min || level > depth) continue; console.log(`${ms(c.total)} ${ms(c.self)} ${"  ".repeat(level)}${k}`); show(c, level + 1); } };
show(root, 0);
