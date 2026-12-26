# Run by `supercov -- python3 probe.py <rounds> <out dir> <plain dir> <env0> <test> <native> <variants dir>` in the copy: what one
# of commander's test processes costs on Linux: time in user and in kernel mode, page faults, switches, and where by perf.
import glob, os, re, resource, shutil, statistics, subprocess, sys, time, urllib.parse
rounds, out, plain, env0, test, native, variants = sys.argv[1:]
os.makedirs(out, exist_ok=True); here = os.path.dirname(os.path.abspath(sys.argv[0]))
own = urllib.parse.unquote(re.search(r'--import=file://(\S+?)/register\.mjs', os.environ['NODE_OPTIONS'])[1])
clean = dict(p.split('=', 1) for p in open(env0, encoding='utf8', errors='surrogateescape').read().split('\0') if '=' in p)
laid = '/tmp/ov/laid'; shutil.copytree(own, laid, symlinks=True)
token = re.search(r'runtimeInstanceToken = "([^"]*)"', open(f'{laid}/runtime.mjs').read())[1]
names = sorted(os.listdir(variants)); now = [None]
def lay(name):
    if now[0] == name: return
    now[0] = name; over = f'{variants}/{name}'
    for f in os.listdir(over):
        text = re.sub(r'\n//# sourceMappingURL=.*\n?$', '\n', open(f'{over}/{f}', encoding='utf8').read())
        if f == 'runtime.mjs': text = '/* eslint-disable */\n' + text.replace('runtimeInstanceToken = "__SUPERCOV_RUNTIME_INSTANCE__"', f'runtimeInstanceToken = "{token}"', 1)
        if f == 'own.cjs': text = text.replace('__SUPERCOV_RUNTIME_INSTANCE__', token, 1)
        if os.path.exists(f'{own}/{f}'): os.remove(f'{own}/{f}')
        open(f'{own}/{f}', 'w', encoding='utf8').write(text)
evidence = [d for d in {os.environ.get('SUPERCOV_EVIDENCE_DIR'), os.environ.get('SUPERCOV_SERVER_EVIDENCE_ROOT')} if d]
def empty():
    for d in evidence:
        for at, _, files in os.walk(d):
            for f in files: os.remove(f'{at}/{f}')
def of(case):
    if case == 'plain': return plain, {**clean, 'NODE_TEST_CONTEXT': 'child-v8'}
    if case == 'native': return plain, {**clean, 'NODE_TEST_CONTEXT': 'child-v8', 'NODE_V8_COVERAGE': '/tmp/ov/v8cov'}
    lay(case); return os.getcwd(), {**os.environ, 'NODE_TEST_CONTEXT': 'child-v8', 'SUPERCOV_COMPILE_CACHE': f'/tmp/ov/cc/{case}'}
files = sorted(glob.glob('tests/*.test.js') + glob.glob('tests/*.test.mjs') + glob.glob('tests/*.test.cjs'))
cases = ['plain', 'native', *names]
def one(cwd, env, cmd):
    a = resource.getrusage(resource.RUSAGE_CHILDREN); t = time.perf_counter()
    subprocess.run(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    w = time.perf_counter() - t; b = resource.getrusage(resource.RUSAGE_CHILDREN)
    return dict(wall=w * 1e3, user=(b.ru_utime - a.ru_utime) * 1e3, sys=(b.ru_stime - a.ru_stime) * 1e3, faults=b.ru_minflt - a.ru_minflt, waits=b.ru_nvcsw - a.ru_nvcsw, taken=b.ru_nivcsw - a.ru_nivcsw)
for c in cases:
    cwd, env = of(c)
    for i in range(2):
        for f in files: one(cwd, env, ['node', f])
    empty()
    if 'eager' in c:
        text = [f for g in ('lib/*.js', 'index.js', 'esm.mjs', 'tests/*.js', 'tests/*.mjs', 'examples/*.js', 'examples/*.mjs', 'tests/fixtures/*.js', 'tests/fixtures/*.mjs') for f in glob.glob(g)]
        for d in glob.glob(f'/tmp/ov/cc/{c}/node/*'):
            r = subprocess.run(['node', '--experimental-vm-modules', '--no-warnings', f'{here}/eager.mjs', d, *text], env=clean, capture_output=True, text=True); print('eager', r.stdout.count('crc ok true V8 header same true'), 'entries written')
import json
lay('0-snap'); cwd, env = of('0-snap'); empty()
for f in files: one(cwd, env, ['node', f])
programs = []; launches = 0
for d in evidence:
    for f in glob.glob(f'{d}/execution*.jsonl'):
        for l in open(f):
            e = json.loads(l)
            if e.get('event') == 'child-launch': launches += 1
            if e.get('event') != 'process' or '/tests/' in (e.get('entrypoint') or '') and '.test.' in e['entrypoint']: continue
            args = e['command']['arguments']
            if any(not isinstance(x, str) for x in args) or not args: continue
            programs.append((e['cwd'], args))
empty(); root = os.getcwd()
print(f'{len(programs)} programs, {launches} launches'); [print('  ', os.path.relpath(c, root), ' '.join(a).replace(root + '/', '')[:120]) for c, a in programs[:80]]
def moved(c, a, to): return c.replace(root, to), [x.replace(root, to) for x in a]
def table(title, work):
    got = {c: [] for c in cases}
    for i in range(int(rounds)):
        for c in (cases if i % 2 == 0 else cases[::-1]):
            cwd, env = of(c); s = {}
            env = {k: v for k, v in env.items() if k != 'NODE_TEST_CONTEXT'} if title.startswith('programs') else env
            for w in work:
                at, args = moved(*w, cwd) if title.startswith('programs') else (cwd, [w])
                for k, v in one(at, env, ['node', *args]).items(): s[k] = s.get(k, 0) + v / len(work)
            got[c].append(s); empty(); shutil.rmtree('/tmp/ov/v8cov', ignore_errors=True)
    m = lambda c, k: statistics.median(x[k] for x in got[c])
    print(f"\n{title}: {len(work)}, {rounds} rounds, per process\n{'':<14}{'wall ms':>9}{'user':>8}{'sys':>8}{'faults':>9}{'waits':>8}{'taken':>8}   over plain: wall, user, sys, faults")
    for c in cases: print(f"{c:<14}{m(c, 'wall'):9.2f}{m(c, 'user'):8.2f}{m(c, 'sys'):8.2f}{m(c, 'faults'):9.0f}{m(c, 'waits'):8.1f}{m(c, 'taken'):8.1f}   " + ' '.join(f"{m(c, k) - m('plain', k):+8.2f}" for k in ('wall', 'user', 'sys', 'faults')), flush=True)
starts = [f for f in files if re.search(r'child_process|execFile|spawn', open(f).read())]
for _ in range(2): table('programs', programs)
table('test files that start programs', starts)
table('test files that start none', [f for f in files if f not in starts])
for c in cases:
    cwd, env = of(c); env = {k: v for k, v in env.items() if k != 'NODE_TEST_CONTEXT'}; d = f'{out}/prof-{c}'; os.makedirs(d, exist_ok=True)
    for i in range(6):
        for w in programs:
            at, args = moved(*w, cwd); subprocess.run(['node', '--cpu-prof', '--cpu-prof-interval', '100', '--cpu-prof-dir', d if i > 1 else '/tmp/ov/warm', *args], cwd=at, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    empty(); shutil.rmtree('/tmp/ov/v8cov', ignore_errors=True)
    r = subprocess.run(['node', f'{here}/merge.mjs', d, str(len(os.listdir(d))), '0.03', '18'], env=clean, capture_output=True, text=True); open(f'{out}/tree-{c}.txt', 'w').write(r.stdout + r.stderr)
    print(f'== {c}, {len(os.listdir(d))} profiles\n' + '\n'.join(r.stdout.splitlines()[:10]), flush=True); shutil.rmtree(d)
w = programs[0]
for c in cases:
    cwd, env = of(c); env = {k: v for k, v in env.items() if k != 'NODE_TEST_CONTEXT'}; at, args = moved(*w, cwd)
    subprocess.run(['strace', '-f', '-c', '-o', f'{out}/strace-{c}-counts.txt', 'node', *args], cwd=at, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    subprocess.run(['strace', '-f', '-r', '-T', '-o', f'{out}/strace-{c}.txt', 'node', *args], cwd=at, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL); empty()
