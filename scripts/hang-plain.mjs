// `dart test --compiler=exe` again and again, by itself and under Supercov in turn: how often does each never end?
import { spawn, spawnSync } from 'node:child_process';
import { cpSync, mkdtempSync } from 'node:fs';
import { resolve } from 'node:path';
const until = Date.now() + Number(process.env.MINUTES) * 60000;
const made = (name) => { const p = resolve(mkdtempSync(resolve(process.env.RUNNER_TEMP, name)), 'dart'); cpSync('tests/fixtures/dart-coverage', p, { recursive: true }); spawnSync('git', ['init', '-q', '.'], { cwd: p }); spawnSync('dart', ['pub', 'get'], { cwd: p, shell: true }); return p; };
const dart = resolve(process.env.RUNNER_TEMP, 'flutter/bin/cache/dart-sdk/bin/dart.exe');
const args = ['test', '--compiler=exe', 'test/more'];
const ways = { plain: [dart, args, made('plain')], supercov: [process.execPath, [resolve('bin/supercov.js'), '--', dart, ...args], made('super')] };
const env = { ...process.env, SUPERCOV_RUST_BINARY: resolve('target/debug/supercov.exe'), NO_COLOR: '1' };
const count = { plain: { runs: 0, hung: 0, failed: 0 }, supercov: { runs: 0, hung: 0, failed: 0 } };
while (Date.now() < until) for (const [name, [program, given, cwd]] of Object.entries(ways)) {
  let said = '', hung = false;
  const child = spawn(program, given, { cwd, env });
  for (const s of [child.stdout, child.stderr]) s.on('data', (d) => { said += d; });
  const timer = setTimeout(() => { hung = true; const tree = spawnSync('powershell', ['-NoProfile', '-Command', 'Get-CimInstance Win32_Process | ? {$_.Name -match "dart|supercov|test"} | % { "$($_.ProcessId) < $($_.ParentProcessId) $($_.CommandLine)" }'], { encoding: 'utf8' }).stdout; console.log(`HUNG ${name} after ${count[name].runs} runs\n${said}\n${tree}`); spawnSync('taskkill', ['/F', '/T', '/PID', String(child.pid)]); }, 60000);
  const code = await new Promise((r) => child.on('close', r)); clearTimeout(timer);
  const c = count[name]; c.runs += 1; if (hung) c.hung += 1; else if (code !== 0) { c.failed += 1; if (c.failed < 4) console.log(`FAILED ${name}: ${code}\n${said}`); }
  if (c.runs % 25 === 0) console.log(JSON.stringify(count));
}
console.log('TOTAL', JSON.stringify(count));
