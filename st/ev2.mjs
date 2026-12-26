// ev2.mjs <log-records.mjs> <evidence dir> <out>: the evidence of a run, without what differs from run to run (attempts named by their test)
import fs from 'node:fs'; import path from 'node:path'; import { pathToFileURL } from 'node:url';
const [,, records, dir, to] = process.argv; const { logRecords } = await import(pathToFileURL(path.resolve(records)).href);
import { unpacked } from './snapshot-events.mjs';
const snapshot = (s) => { const { hits = [], decisions = [], logicals = [], comparisons = [], events = [] } = unpacked(s); return { hits, decisions, logicals, comparisons, events: events.map(({ timestampMs, ...event }) => event) }; };
import { createHash } from 'node:crypto';
// A record that says what names its test, as one with the test's id.
const parse = (l) => { const r = JSON.parse(l); if (!r?.registration) return r; const { registration: { line = 0, column = 0, parent, ordinal }, scope, ...rest } = r; const runner = r.provenance.runner;
  const parts = [runner, r.testFile ?? 'unknown', line, column, r.test, ...(r.role === 'setup' ? ['role', 'setup'] : []), ...(parent ? ['parent', parent] : []), ...(ordinal ? ['registration', ordinal] : [])];
  const testId = `${runner}:${createHash('sha256').update(parts.length > 5 ? JSON.stringify(['registration-v2', ...parts]) : parts.join('\0')).digest('hex').slice(0, 24)}`;
  const { testKey, retry, attemptId, ...writer } = scope ?? {}; return { testId, ...(scope ? { scope: { ...writer, testId, testKey, retry, attemptId } } : {}), ...rest }; };
const files = []; const walk = (d) => { for (const e of fs.readdirSync(d, { withFileTypes: true })) { const f = path.join(d, e.name); if (e.isDirectory()) walk(f); else files.push(f); } }; walk(dir);
const texts = files.map((f) => [f, fs.readFileSync(f, 'utf8')]);
const named = new Map();
for (const [f, t] of texts) if (/\.jsonl$/.test(f)) for (const l of t.split('\n')) if (l) { const r = parse(l); const s = r.scope; if (s?.attemptId) named.set(s.attemptId, `${s.testId}#${s.retry}`); }
const scrub = (text) => { let t = text.replace(/[A-Za-z0-9_.:]+-\d+-[0-9a-z]+(?=["-])/g, (m) => named.get(m) ?? m); for (const [id, name] of named) if (t.includes(id)) t = t.replaceAll(id, name); return t.replace(/"testKey":"[^"]*"/g, '"testKey":"K"').replace(/process-\d+-[0-9a-f]+-/g, 'process-P-').replace(/node:test-\d+-[0-9a-z]+/g, 'node:test-P-T').replace(/-[0-9a-f]{6}[0-9a-z]{5}(?![0-9a-z])/g, '-T').replace(/"workerId":"([a-z:]+)-[^"]*"/g, '"workerId":"$1"').replace(/"(startedAtMs|endedAtMs|durationMs|atMs|time|timestampMs|ms|pid|ppid|uptimeMs|child|ranMs)":[0-9.]+/g, '"$1":0').replace(/"at":"\d[^"]*"/g, '"at":"T"'); };
const event = ({ timestampMs, scope, phaseId, ...probe }) => [phaseId ?? null, probe];
const lines = [];
for (const [f, t] of texts) { if (!/\.jsonl$/.test(f)) { lines.push('FILE ' + scrub(path.relative(dir, f))); continue; }
  for (const l of t.split('\n')) { if (!l) continue; const r = parse(l); if (r.log) for (const e of logRecords(r.log)) lines.push(scrub(`J ${path.relative(dir, f).replace(/[^/]*$/, '')} ${JSON.stringify(event(e))}`)); else { if (r.runtime) r.runtime = r.runtime.map(snapshot); if (r.server?.log) r.server = [...logRecords(r.server.log)].map(event); lines.push(scrub(JSON.stringify(r))); } } }
lines.sort(); fs.writeFileSync(to, lines.join('\n') + '\n'); console.log(dir, files.length, 'files', lines.length, 'lines');
