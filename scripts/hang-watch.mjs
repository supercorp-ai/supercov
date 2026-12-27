// Loops the Dart integration; a step older than LIMIT is recorded with every process and its stacks, then ended.
import { spawn, spawnSync, execFileSync } from 'node:child_process';
import { readFileSync, existsSync, writeFileSync, mkdirSync, readdirSync, cpSync } from 'node:fs';
import { resolve } from 'node:path';
const LIMIT = 170000, until = Date.now() + Number(process.env.MINUTES ?? 35) * 60000;
const file = resolve(process.env.RUNNER_TEMP, 'hang.json'), out = resolve('hangs'); mkdirSync(out, { recursive: true });
const ps = (text) => spawnSync('powershell', ['-NoProfile', '-Command', text], { encoding: 'utf8', maxBuffer: 1 << 26 }).stdout ?? '';
const kits = 'C:\\Program Files (x86)\\Windows Kits\\10\\Debuggers\\x64\\cdb.exe';
console.log('cdb', existsSync(kits));
let round = 0, hangs = 0;
while (Date.now() < until) {
  round += 1; writeFileSync(file, '{}');
  const began = Date.now(); let seen = '';
  const child = spawn(process.execPath, ['scripts/dart-coverage-integration.mjs', 'dart'], { stdio: 'inherit', env: { ...process.env, HANG_FILE: file, KEEP: '1' } });
  const done = new Promise((r) => child.on('exit', r));
  const timer = setInterval(() => {
    let now; try { now = JSON.parse(readFileSync(file, 'utf8')); } catch { return; }
    if (!now.at || Date.now() - now.at < LIMIT || seen === String(now.at)) return;
    seen = String(now.at); hangs += 1;
    const name = resolve(out, `round${round}-${hangs}`);
    const all = JSON.parse(ps('Get-CimInstance Win32_Process | Select ProcessId,ParentProcessId,Name,CommandLine,CreationDate,UserModeTime,KernelModeTime,ThreadCount | ConvertTo-Json -Depth 3'));
    const ours = [], walk = (pid, depth) => { for (const p of all) if (p.ParentProcessId === pid && p.ProcessId !== pid) { ours.push([depth, p]); walk(p.ProcessId, depth + 1); } };
    walk(child.pid, 0);
    for (const p of all) if (/dart|supercov/iu.test(p.Name) && !ours.some(([, o]) => o.ProcessId === p.ProcessId)) ours.push(['orphan', p]);
    let text = `HANG in round ${round}: ${now.said}\n` + ours.map(([d, p]) => `${typeof d === 'number' ? '  '.repeat(d) : d + ' '}${p.ProcessId} < ${p.ParentProcessId} ${p.Name} threads ${p.ThreadCount} cpu ${((Number(p.UserModeTime) + Number(p.KernelModeTime)) / 1e7).toFixed(1)}s ${p.CreationDate} ${String(p.CommandLine).slice(0, 400)}`).join('\n');
    text += '\n' + ps('Get-NetTCPConnection -ErrorAction SilentlyContinue | ? {$_.LocalAddress -eq "127.0.0.1"} | Select LocalPort,RemotePort,State,OwningProcess | ft -auto | Out-String -Width 200');
    console.log(text); writeFileSync(`${name}.txt`, text);
    if (existsSync(kits)) for (const [, p] of ours) if (/supercov|dart/iu.test(p.Name)) {
      const stack = spawnSync(kits, ['-pv', '-p', String(p.ProcessId), '-y', resolve('target/debug'), '-c', '~*k 40;q'], { encoding: 'utf8', timeout: 60000, maxBuffer: 1 << 26 });
      writeFileSync(`${name}-${p.Name}-${p.ProcessId}.stack.txt`, `${p.CommandLine}\n${stack.stdout}`);
      if (/supercov/iu.test(p.Name)) console.log(String(stack.stdout).split('\n').filter((l) => /supercov!|^\.? *\d+ +Id/u.test(l)).slice(0, 60).join('\n'));
    }
    try { cpSync(resolve(now.cwd, '.supercov'), `${name}-store`, { recursive: true, filter: (p) => !/node_modules|\.dill$/u.test(p) }); } catch (e) { console.log('no store copy', e.message); }
    for (const [, p] of ours.reverse()) spawnSync('taskkill', ['/F', '/PID', String(p.ProcessId)]);
  }, 5000);
  const code = await done; clearInterval(timer);
  console.log(`== round ${round}: exit ${code} after ${((Date.now() - began) / 1000).toFixed(0)} s, ${hangs} hang(s)`);
}
