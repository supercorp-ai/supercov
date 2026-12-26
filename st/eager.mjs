// eager.mjs <node cache dir> <files…>: writes Node's compile cache entries of ES modules again with every function compiled
import fs from 'node:fs'; import path from 'node:path'; import vm from 'node:vm'; import v8 from 'node:v8'; import zlib from 'node:zlib'; import { pathToFileURL } from 'node:url';
const [,, dir, ...files] = process.argv; const MAP = '\n//# sourceMappingURL=';
const entries = new Map();
for (const f of fs.readdirSync(dir)) { const d = fs.readFileSync(path.join(dir, f)); if (d.length < 20) continue; const h = [0, 4, 8, 12, 16].map((i) => d.readUInt32LE(i)); if (h[0] !== 0x8adfdbb2) { console.log('magic', f, h[0].toString(16)); continue; } entries.set(`${h[1]}:${h[3]}`, { f, h, d }); }
for (const file of files) {
  let text = fs.readFileSync(file, 'utf8'); const at = text.indexOf('//# sourceMappingURL='); const code = at < 0 ? text : text.slice(0, at);
  const hit = [code, text, code.replace(/\n$/, '') + '\n//# sourceMappingURL=held'].map((t) => [t, entries.get(`${Buffer.byteLength(t)}:${zlib.crc32(t)}`)]).find((x) => x[1]);
  if (!hit) { console.log('no entry', file, code.length, text.length); continue; }
  const [source, { f, h, d }] = hit; const id = pathToFileURL(file).href;
  const t0 = performance.now(); v8.setFlagsFromString('--no-lazy'); let m; try { m = new vm.SourceTextModule(source, { identifier: id }); } finally { v8.setFlagsFromString('--lazy'); }
  const data = m.createCachedData(); const t1 = performance.now(); const old = d.subarray(20);
  const same = old.subarray(0, 16).equals(data.subarray(0, 16)); 
  console.log(path.relative(process.cwd(), file), 'crc ok', zlib.crc32(old) === h[4], 'V8 header same', same, 'code', source.length, 'old', old.length, 'eager', data.length, (t1 - t0).toFixed(1) + ' ms');
  if (!same) { console.log(old.subarray(0, 32).toString('hex'), data.subarray(0, 32).toString('hex')); continue; }
  const head = Buffer.alloc(20); [h[0], h[1], data.length, h[3], zlib.crc32(data)].forEach((v, i) => head.writeUInt32LE(v, i * 4)); fs.writeFileSync(path.join(dir, f), Buffer.concat([head, data]));
}
