"""Whole-test skips for clientMessageRelay t0/t1 on the deep theorems (Tests/DeepRelayProof.lean), over
the commits after the pin and the mutations.

  python3 deep-hist.py <supergateway clone with node_modules> <out.jsonl>

Per revision: relayClientMessage.ts translated to IR; same IR as the pin -> the theorems hold
unchanged; else the theorems are re-checked on the new IR (#kernel_rfl). The tests run in Node
(pinned test file, revision's src/) at every revision whose src/lib/relayClientMessage.ts or src/types.ts changed."""
import json, os, re, shutil, subprocess, sys, tempfile
W = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SG = os.path.abspath(sys.argv[1])
PIN = '0e25afeeefe4000b2ef99a1b7aa38675464091f4'
TL = f'{W}/target/release/supercov-lean'
tmp = tempfile.mkdtemp()
proof = open(f'{W}/lean/Tests/DeepRelayProof.lean').read()
i0 = proof.index('def relayIR'); i1 = proof.index('\n/-- The test')
def git(*a): return subprocess.run(['git', '-C', SG, *a], capture_output=True, text=True, check=True).stdout
def ir_of(src_text, types_text):
    d = tempfile.mkdtemp(dir=tmp); os.makedirs(f'{d}/src/lib')
    open(f'{d}/src/lib/relayClientMessage.ts', 'w').write(src_text); open(f'{d}/src/types.ts', 'w').write(types_text)
    subprocess.run([TL, 'translate', '--out', f'{d}/out', '--root', d, f'{d}/src/lib/relayClientMessage.ts'], capture_output=True, check=True)
    q = subprocess.run([TL, 'ir', '--lean', 'relayIR', f'{d}/out/Generated/M_src_lib_relayClientMessage.lean'], capture_output=True, text=True)
    return q.stdout.strip() if q.returncode == 0 else 'ERROR ' + q.stderr[-300:]
def check(ir):
    f = f'{tmp}/P.lean'
    open(f, 'w').write(proof[:i0] + ir + '\n' + proof[i1:])
    q = subprocess.run(['lake', 'env', 'lean', f], cwd=f'{W}/lean', capture_output=True, text=True, timeout=900)
    errs = [l for l in (q.stdout + q.stderr).splitlines() if 'error' in l]
    return {'holds': q.returncode == 0 and not errs, 'errors': [e[-200:] for e in errs[:4]]}
def node(d, name):
    q = subprocess.run(['node', '--import', 'tsx', '--test', f'--test-name-pattern=^{re.escape(name)}$', 'tests/clientMessageRelay.test.ts'],
                       cwd=d, capture_output=True, text=True, timeout=300, env=dict(os.environ, TS_NODE_TRANSPILE_ONLY='true'))
    o = q.stdout + q.stderr
    f = re.search(r'(?:#|ℹ) fail (\d+)', o); p = re.search(r'(?:#|ℹ) pass (\d+)', o)
    return 'fail' if f and int(f.group(1)) else 'pass' if p and int(p.group(1)) and q.returncode == 0 else 'error'
T = {'t0': 'the client’s initialized notification is absorbed, not relayed or echoed', 't1': 'every other client notification reaches the server'}
pin_src = git('show', f'{PIN}:src/lib/relayClientMessage.ts'); pin_types = git('show', f'{PIN}:src/types.ts')
pin_ir = ir_of(pin_src, pin_types)
assert pin_ir in proof, 'pinned IR differs from the committed proof'
revs = [('commit', c) for c in git('rev-list', '--reverse', '--topo-order', f'{PIN}..origin/main').split()]
muts = [json.loads(l) for l in open(f'{W}/lean/SgTests/data/mutations-0e25afe.jsonl')]
revs += [('mut', m['id']) for m in muts]
out = open(sys.argv[2], 'w')
for kind, ident in revs:
    if kind == 'commit':
        src = git('show', f'{ident}:src/lib/relayClientMessage.ts'); types = git('show', f'{ident}:src/types.ts')
    else:
        m = next(x for x in muts if x['id'] == ident)
        src, types = pin_src, pin_types
        if m['file'] == 'src/lib/relayClientMessage.ts': src = src.replace(m['old'], m['new'])
        elif m['file'] == 'src/types.ts': types = types.replace(m['old'], m['new'])
    changed = (src, types) != (pin_src, pin_types)
    rec = {'revision': f'{kind} {ident}', 'source_changed': changed}
    if changed:
        ir = ir_of(src, types)
        rec['ir_changed'] = ir != pin_ir
        if rec['ir_changed']:
            rec['lean'] = check(ir)
        d = tempfile.mkdtemp(dir=tmp)
        subprocess.run(f'git -C "{SG}" archive {PIN} | tar -x -C "{d}"', shell=True, check=True)
        open(f'{d}/src/lib/relayClientMessage.ts', 'w').write(src); open(f'{d}/src/types.ts', 'w').write(types)
        if kind == 'commit':
            shutil.rmtree(f'{d}/src'); subprocess.run(f'git -C "{SG}" archive {ident} src | tar -x -C "{d}"', shell=True, check=True)
        os.symlink(f'{SG}/node_modules', f'{d}/node_modules')
        rec['node'] = {k: node(d, v) for k, v in T.items()}
        shutil.rmtree(d)
    out.write(json.dumps(rec) + '\n'); out.flush(); print(json.dumps(rec)[:300], flush=True)
