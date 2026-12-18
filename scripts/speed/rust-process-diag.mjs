// Diagnostic (not for merge): where a Rust test process's extra time goes.
// For each libtest binary of the plain clone and its instrumented twin:
//   whole   plain binary run once (libtest's own threads)
//   each    plain binary, one process per test (--exact), nproc at a time
//   inst    instrumented binary, one process per test, evidence recorded
//   noregion instrumented binary, one process per test, no evidence directory
// node scripts/speed/rust-process-diag.mjs <plain dir> <supercov dir> <perf or "">
import { spawn, spawnSync } from 'node:child_process';
import { mkdtempSync, readdirSync, statSync } from 'node:fs';
import { availableParallelism, tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';

const [plainDir, supercovDir, perf] = process.argv.slice(2);
const jobs = availableParallelism();

function executables(dir, root) {
  const out = spawnSync('cargo', ['test', '--workspace', '--no-run', '--message-format=json'], { cwd: dir, encoding: 'utf8', maxBuffer: 1 << 28 });
  return out.stdout.split('\n').filter(Boolean).map((l) => { try { return JSON.parse(l); } catch { return {}; } })
    .filter((m) => m.reason === 'compiler-artifact' && m.executable && m.profile?.test)
    .map((m) => ({ path: m.executable, name: m.target.name, kind: m.target.kind[0], cwd: dirname(m.manifest_path) }));
}

function walk(dir, found = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) walk(path, found);
    else if (entry.isFile() && /\/debug\/deps\/[^/]+-[0-9a-f]{16}$/.test(path) && (statSync(path).mode & 0o111)) found.push(path);
  }
  return found;
}

function list(binary, cwd) {
  const out = spawnSync(binary, ['--list', '--format', 'terse'], { cwd, encoding: 'utf8' });
  return out.stdout.split('\n').filter((l) => l.endsWith(': test')).map((l) => l.slice(0, -': test'.length));
}

async function pool(tasks) {
  const started = performance.now();
  let next = 0;
  const failures = [];
  await Promise.all(Array.from({ length: jobs }, async () => {
    while (next < tasks.length) {
      const task = tasks[next++];
      await new Promise((done) => {
        const child = spawn(task.binary, task.args, { cwd: task.cwd, env: task.env, stdio: 'ignore' });
        child.on('exit', (code) => { if (code !== 0) failures.push(task.args.join(' ')); done(); });
      });
    }
  }));
  return { ms: Math.round(performance.now() - started), failures: failures.length };
}

function timedWhole(binary, cwd) {
  const started = performance.now();
  const out = spawnSync(binary, [], { cwd, stdio: 'ignore' });
  return { ms: Math.round(performance.now() - started), status: out.status };
}

const instrumented = walk(join(supercovDir, '.supercov'));
const rows = [];
for (const artifact of executables(plainDir)) {
  const prefix = basename(artifact.path).replace(/-[0-9a-f]{16}$/, '');
  const twins = instrumented.filter((p) => basename(p).replace(/-[0-9a-f]{16}$/, '') === prefix)
    .sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs);
  const tests = list(artifact.path, artifact.cwd);
  if (tests.length < 20 || !twins.length) continue;
  // The twin whose test list matches.
  const twin = twins.find((t) => list(t, artifact.cwd).join('\n') === tests.join('\n'));
  if (!twin) { rows.push(`${prefix}: no matching instrumented twin of ${twins.length}`); continue; }
  const base = { ...process.env };
  const evidence = mkdtempSync(join(tmpdir(), 'diag-evidence-'));
  const per = (binary, env) => tests.map((test, i) => ({
    binary, args: ['--exact', test], cwd: artifact.cwd,
    env: typeof env === 'function' ? env(i) : env,
  }));
  const whole = timedWhole(artifact.path, artifact.cwd);
  const each = await pool(per(artifact.path, base));
  const inst = await pool(per(twin, (i) => ({ ...base, SUPERCOV_RUN_ID: 'diag', SUPERCOV_RUST_EVIDENCE_DIR: join(evidence, String(i)) })));
  const noregion = await pool(per(twin, base));
  const regionBytes = readdirSync(join(evidence, '0'), { withFileTypes: true }).map((e) => `${e.name}:${statSync(join(evidence, '0', e.name)).size}`).join(' ');
  rows.push(`${prefix} (${artifact.kind}, ${tests.length} tests, ${jobs} jobs): whole ${whole.ms} ms; each ${each.ms} ms (${each.failures} failed); instrumented ${inst.ms} ms (${inst.failures} failed); instrumented without region ${noregion.ms} ms (${noregion.failures} failed); test 0 evidence ${regionBytes}`);
  if (perf) {
    for (const [label, binary, env] of [['each', artifact.path, base], ['inst', twin, { ...base, SUPERCOV_RUN_ID: 'diag', SUPERCOV_RUST_EVIDENCE_DIR: join(evidence, 'perf') }], ['noregion', twin, base]]) {
      const driver = `for t in $(${binary} --list --format terse | sed -n 's/: test$//p'); do echo "$t"; done | xargs -P ${jobs} -I{} ${binary} --exact {} >/dev/null 2>&1`;
      const stat = spawnSync(perf, ['stat', '-e', 'task-clock,page-faults,context-switches,cpu-migrations', '-x', ',', '--', 'bash', '-c', driver], { cwd: artifact.cwd, env, encoding: 'utf8' });
      rows.push(`  perf ${label}: ${stat.stderr.trim().split('\n').map((l) => l.split(',').slice(0, 3).join(' ')).join(' | ')}`);
    }
  }
}
console.log(rows.join('\n'));
