# Run by `supercov -- python3 rounds.py <rounds> <out dir> <plain dir> <env0> <test> <native> <variants dir>` in the workspace copy:
# plain, the native tool and each variant of the runtime (a directory of files laid over the copy's) take turns on one machine.
import json, os, re, resource, shutil, statistics, subprocess, sys, time, urllib.parse
rounds, out, plain, env0, test, native, variants = sys.argv[1:]
os.makedirs(out, exist_ok=True)
own = urllib.parse.unquote(re.search(r'--import=file://(\S+?)/register\.mjs', os.environ['NODE_OPTIONS'])[1])
clean = dict(p.split('=', 1) for p in open(env0, encoding='utf8', errors='surrogateescape').read().split('\0') if '=' in p)
laid = '/tmp/ov/laid'
if not os.path.exists(laid): shutil.copytree(own, laid, symlinks=True)
token = re.search(r'runtimeInstanceToken = "([^"]*)"', open(f'{laid}/runtime.mjs').read())[1]
names = sorted(os.listdir(variants))
sizes = []
for f in json.load(open(f'{own}/authored-sources.json')):
    b = open(f, 'rb').read(); at = b.rfind(b'\n//# sourceMappingURL=data:application/json;base64,'); sizes += [len(b) if at < 0 else at, len(b)]
json.dump(sizes, open(f'{own}/authored-sizes.json', 'w'))
def lay(name):
    over = f'{variants}/{name}'
    for f in os.listdir(laid):
        p = f'{laid}/{f}'
        if not os.path.isfile(p) or not f.endswith(('.mjs', '.cjs')): continue
        if os.path.exists(f'{own}/{f}'): os.remove(f'{own}/{f}')
        shutil.copyfile(p, f'{own}/{f}')
    for f in os.listdir(own):
        if f.endswith(('.mjs', '.cjs')) and not os.path.exists(f'{laid}/{f}') and not os.path.exists(f'{over}/{f}'): os.remove(f'{own}/{f}')
    for f in os.listdir(over):
        text = open(f'{over}/{f}', encoding='utf8').read()
        text = re.sub(r'\n//# sourceMappingURL=.*\n?$', '\n', text)
        if f == 'runtime.mjs': text = '/* eslint-disable */\n' + text.replace('runtimeInstanceToken = "__SUPERCOV_RUNTIME_INSTANCE__"', f'runtimeInstanceToken = "{token}"', 1)
        if f == 'own.cjs': text = text.replace('__SUPERCOV_RUNTIME_INSTANCE__', token, 1)
        if os.path.exists(f'{own}/{f}'): os.remove(f'{own}/{f}')
        open(f'{own}/{f}', 'w', encoding='utf8').write(text)
evidence = [d for d in {os.environ.get('SUPERCOV_EVIDENCE_DIR'), os.environ.get('SUPERCOV_SERVER_EVIDENCE_ROOT')} if d]
def empty(keep=None):
    for d in evidence:
        for at, _, files in os.walk(d):
            for f in files:
                if keep: t = f'{keep}/{os.path.basename(d)}/{os.path.relpath(at, d)}'; os.makedirs(t, exist_ok=True); shutil.copyfile(f'{at}/{f}', f'{t}/{f}')
                os.remove(f'{at}/{f}')
def run(case, log):
    if case == 'plain': cwd, env, cmd = plain, clean, test
    elif case == 'native': cwd, env, cmd = plain, clean, native
    else: cwd, env, cmd = os.getcwd(), {**os.environ, 'SUPERCOV_COMPILE_CACHE': f'/tmp/ov/cc/{case}'}, test
    if case not in ('plain', 'native'): lay(case)
    a = resource.getrusage(resource.RUSAGE_CHILDREN); t = time.perf_counter()
    with open(log, 'wb') as f: r = subprocess.run(['bash', '-c', cmd], cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT)
    w = time.perf_counter() - t; b = resource.getrusage(resource.RUSAGE_CHILDREN)
    return dict(case=case, wall=w * 1e3, cpu=(b.ru_utime + b.ru_stime - a.ru_utime - a.ru_stime) * 1e3, exit=r.returncode)
cases = ['plain', *(['native'] if native else []), *names]
empty()
for c in cases:
    for i in range(2):
        r = run(c, f'{out}/warm-{c}.log'); print('warm', c, i, round(r['wall']), round(r['cpu']), 'exit', r['exit'], flush=True)
        empty(f'/tmp/ov/evidence/{c}' if i and c in names else None)
    if 'eager' in c:
        import glob
        files = [f for g in ('lib/*.js', 'index.js', 'esm.mjs', 'tests/*.js', 'tests/*.mjs', 'examples/*.js', 'examples/*.mjs', 'tests/fixtures/*.js', 'tests/fixtures/*.mjs') for f in glob.glob(g)]
        for d in glob.glob(f'/tmp/ov/cc/{c}/node/*'):
            r = subprocess.run(['node', '--experimental-vm-modules', '--no-warnings', os.path.join(os.path.dirname(os.path.abspath(sys.argv[0])), 'eager.mjs'), d, *files], env=clean, capture_output=True, text=True)
            print('eager', len(files), 'files,', r.stdout.count('crc ok true V8 header same true'), 'entries written,', r.stdout.count('no entry'), 'without one', r.stderr[:300], flush=True)
got = {c: [] for c in cases}
with open(f'{out}/samples.jsonl', 'w') as f:
    for i in range(int(rounds)):
        for j in range(len(cases)):
            c = cases[(i + j) % len(cases)] if i % 2 == 0 else cases[(i - j) % len(cases)]
            r = {**run(c, f'{out}/last-{c}.log'), 'round': i}; empty()
            got[c].append(r); f.write(json.dumps(r) + '\n'); f.flush()
se = lambda l: statistics.stdev(l) / len(l) ** .5 if len(l) > 1 else 0
ref = names[0]
print(f"{'':<16}{'wall':>8}{'cpu':>8}   over plain: wall, cpu      against {ref}: wall ± se, cpu ± se, faster")
for c in cases:
    w = [x['wall'] for x in got[c]]; u = [x['cpu'] for x in got[c]]
    dw = [x['wall'] - y['wall'] for x, y in zip(got[c], got[ref])]; du = [x['cpu'] - y['cpu'] for x, y in zip(got[c], got[ref])]
    pw = [x['wall'] - y['wall'] for x, y in zip(got[c], got['plain'])]; pu = [x['cpu'] - y['cpu'] for x, y in zip(got[c], got['plain'])]
    m = statistics.median
    print(f"{c:<16}{m(w):8.0f}{m(u):8.0f}   {m(pw):+8.0f} {m(pu):+8.0f}      {m(dw):+7.0f} ± {se(dw):3.0f}  {m(du):+7.0f} ± {se(du):3.0f}  {sum(x < 0 for x in dw)}/{len(dw)}  exits {sorted({x['exit'] for x in got[c]})}")
profile = os.environ.get('OV_PROFILE')
if profile:
    for i in range(int(profile)):
        for c in cases:
            d = f'/tmp/ov/prof/{c}-{i + 1}'; os.makedirs(d, exist_ok=True)
            flags = f'--cpu-prof --cpu-prof-interval=250 --cpu-prof-dir={d}'
            keep = (clean if c in ('plain', 'native') else os.environ).get('NODE_OPTIONS')
            target = clean if c in ('plain', 'native') else os.environ
            target['NODE_OPTIONS'] = f'{flags} {keep}' if keep else flags
            print('profiled', c, round(run(c, f'{out}/prof-{c}.log')['wall']), flush=True); empty()
            if keep is None: del target['NODE_OPTIONS']
            else: target['NODE_OPTIONS'] = keep

    here = os.path.dirname(os.path.abspath(sys.argv[0]))
    for c in cases:
        if c == 'native': continue
        d = f'/tmp/ov/merged/{c}'; os.makedirs(d, exist_ok=True)
        for i in range(int(profile)):
            for f in os.listdir(f'/tmp/ov/prof/{c}-{i + 1}'): shutil.move(f'/tmp/ov/prof/{c}-{i + 1}/{f}', f'{d}/{i}-{f}')
        r = subprocess.run(['node', f'{here}/merge.mjs', d, profile, '0.2', '26', own], env=clean, capture_output=True, text=True); open(f'{out}/tree-{c}.txt', 'w').write(r.stdout + r.stderr)
        text = r.stdout; at = text.find("by line of Supercov's")
        print(f'== {c}, {len(os.listdir(d))} profiles\n' + '\n'.join(text.splitlines()[:9 if c == "plain" else 100]) + ('' if at < 0 else '\n\n' + text[at:text.index('\ntree (total')]), flush=True)
        if c != 'plain':
            a = dict(json.load(open('/tmp/ov/merged/plain.self.json'))); b = dict(json.load(open(f'{d}.self.json')))
            d2 = sorted(((b.get(k, 0) - a.get(k, 0), k) for k in {*a, *b} if not re.search(r"own\.cjs|v8CoverageHook|register\.mjs|nodeTest\.mjs|mocha\.mjs", k)), reverse=True)
            print(f"\nNode's and the project's functions, self, over plain ({sum(x[0] for x in d2):.2f} in all):"); [print(f'{x:8.3f} {a.get(k, 0):8.3f} {b.get(k, 0):8.3f}  {k[:100]}') for x, k in d2[:110]]; print('   ...'); [print(f'{x:8.3f} {a.get(k, 0):8.3f} {b.get(k, 0):8.3f}  {k[:100]}') for x, k in d2[-15:]]
