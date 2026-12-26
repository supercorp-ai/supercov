"""hang2.py <plain|measured> <minutes> <at once> <limit s> <supercov> <node_modules>: `npx vitest run` in Browser Mode
again and again on a busy machine; where one runs into the limit, what its processes do"""
import os, signal, subprocess, sys, threading, time
mode = sys.argv[1]; minutes, at_once, limit = map(int, sys.argv[2:5]); supercov = os.path.abspath(sys.argv[5]); modules = os.path.abspath(sys.argv[6])
here = os.path.dirname(os.path.abspath(__file__)); say = threading.Lock(); took = []; hung = []; failed = []; end = time.monotonic() + minutes * 60
FILES = {
    'package.json': '{ "name": "cart", "type": "module" }',
    '.gitignore': 'node_modules\n.supercov\n',
    'vitest.config.js': 'import { defineConfig } from "vitest/config";\nimport { playwright } from "@vitest/browser-playwright";\nexport default defineConfig({ test: { browser: { enabled: true, provider: playwright(), headless: true, instances: [{ browser: "chromium" }] } } });\n',
    'src/cart.js': 'export function shipping(sum) {\n  if (sum >= 50) {\n    return 0;\n  }\n  return 5;\n}\n\nexport function label(name) {\n  return name.trim().toUpperCase();\n}\n\nexport function countdown(n) {\n  let i = n;\n  while (i > 0) {\n    i--;\n  }\n  return i;\n}\n',
    'test/cart.test.js': 'import { expect, it } from "vitest";\nimport { shipping, label } from "../src/cart.js";\nit("ships big orders free", () => { expect(localStorage.getItem("seen")).toBe(null); localStorage.setItem("seen", "1"); expect(shipping(80)).toBe(0); });\nit("charges small orders", () => expect(shipping(10)).toBe(5));\nit("labels", () => expect(label(" a ")).toBe("A"));\n',
    'test/count.test.js': 'import { expect, it } from "vitest";\nimport { countdown } from "../src/cart.js";\nit("counts down", () => expect(countdown(3)).toBe(0));\n',
}
def table():
    rows = {}
    for line in subprocess.run(['ps', '-eo', 'pid=,ppid=,etimes=,time=,stat=,wchan:32=,args='], capture_output=True, text=True).stdout.splitlines():
        pid, ppid, rest = line.split(None, 2); rows[int(pid)] = (int(ppid), rest)
    return rows
def tree(root):
    rows = table(); found = []
    def walk(pid, depth):
        if pid not in rows: return
        found.append((pid, depth, rows[pid][1]))
        for child, (parent, _) in sorted(rows.items()):
            if parent == pid: walk(child, depth + 1)
    walk(root, 0); return found
def one(n, at, project):
    out = open(f'out-{at}.txt', 'w+')
    env = {**os.environ, 'CI': '1', 'NO_COLOR': '1'}
    command = ['npx', 'vitest', 'run']
    if mode == 'measured': command = [supercov, '--', *command]; env['SUPERCOV_MUTANTS'] = '1'
    child = subprocess.Popen(command, stdout=out, stderr=subprocess.STDOUT, start_new_session=True, cwd=project, env=env)
    began = time.monotonic()
    try:
        code = child.wait(limit); took.append(time.monotonic() - began)
        if code:
            failed.append(n); out.seek(0)
            with say: print(n, 'exit', code, round(took[-1], 1), out.read()[-2500:] if len(failed) < 6 else '', flush=True)
        return
    except subprocess.TimeoutExpired: pass
    hung.append(n)
    with say:
        print(f'==== {n} HANGS after {limit} s', flush=True)
        found = tree(child.pid)
        for pid, depth, rest in found: print('  ' * depth, pid, rest[:300], flush=True)
        for pid, depth, rest in found:
            args = rest.split(None, 4)[-1]
            if args.startswith('node') or '/node' in args[:60] or args.startswith('npm'):
                print('-- node', pid, flush=True)
                try: print(subprocess.run(['node', f'{here}/ask.mjs', str(pid)], capture_output=True, text=True, timeout=25).stdout[-6000:], flush=True)
                except subprocess.TimeoutExpired: print('no answer', flush=True)
        out.seek(0); print('-- what it said'); print(out.read()[-3000:], flush=True)
        time.sleep(30); again = tree(child.pid); print('-- 30 s later the same processes:', [p for p, _, _ in again] == [p for p, _, _ in found], flush=True)
        for pid, depth, rest in reversed(found):
            try: os.kill(pid, signal.SIGKILL)
            except OSError: pass
def worker(at):
    project = os.path.abspath(f'project-{at}'); os.makedirs(project)
    for name, text in FILES.items():
        os.makedirs(os.path.dirname(os.path.join(project, name)), exist_ok=True); open(os.path.join(project, name), 'w').write(text)
    os.symlink(modules, os.path.join(project, 'node_modules'))
    git = ['git', '-c', 'user.name=t', '-c', 'user.email=t@t', '-C', project]
    subprocess.run([*git, 'init', '-q']); subprocess.run([*git, 'add', '-A']); subprocess.run([*git, 'commit', '-qm', 'cart'])
    n = at
    while time.monotonic() < end and len(hung) < 4:
        one(n, at, project); n += at_once
        if mode == 'measured' and (n // at_once) % 40 == 0: subprocess.run([supercov, 'runs', 'clean', '--keep', '1'], cwd=project, capture_output=True)
threads = [threading.Thread(target=worker, args=(at,)) for at in range(at_once)]
[t.start() for t in threads]; [t.join() for t in threads]
took.sort(); print(f'{mode}: {len(took)} ended, {len(failed)} failed, median {took[len(took) // 2]:.1f} s, longest {took[-1]:.1f} s; {len(hung)} hung: {hung}', flush=True)
