"""The calls each theorem's test makes into the project's code, with their values (route 1b):

  python3 capture.py <supercov binary> <checkout> <routes.jsonl | tests.jsonl> <out.jsonl> [shard k/n]

Each test of a theorem (routes.jsonl, route not "not") runs alone under
`supercov --capture-values` (Node's --test-name-pattern), so every call a run records is that
test's; `supercov runs <run> values` gives them. One JSON line per call of a `src/` function,
the capture's record with the theorem's fields added: file, i, test, n, theorem. Given the tests
list (tests-*.jsonl, every test) instead, theorem is null, and one line per test
(`{"tested": …, "calls": n, "ms": Node ms}`) also records tests that made no call."""
import json, os, re, shlex, subprocess, sys, tempfile
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from general import shard  # noqa: E402

binary, checkout, routes_f, out_f = sys.argv[1:5]
routes = shard([json.loads(l) for l in open(routes_f) if l.strip()], sys.argv[5] if len(sys.argv) > 5 else '')
work = tempfile.mkdtemp()
seen = set()
with open(out_f, 'w') as out:
    for r in routes:
        if r.get('route') == 'not' or (r['file'], r['test']) in seen:
            continue
        seen.add((r['file'], r['test']))
        idf = os.path.join(work, 'id')
        if os.path.exists(idf):
            os.unlink(idf)
        pat = '^' + re.escape(r['test']) + '$'
        env = dict(os.environ, SUPERCOV_CAPTURE_VALUES='1', SUPERCOV_RUN_ID_FILE=idf)
        why = ''
        try:
            cmd = ['node', '--import', 'tsx', '--test', '--experimental-test-module-mocks', f'--test-name-pattern={pat}',
                   r['file']]
            if os.environ.get('CAPTURE_BUILD'):
                # supercov's isolated copy leaves out dist/: end-to-end tests that spawn `node dist/index.js`
                # fail there unless the measured command builds it (from the instrumented sources)
                cmd = ['sh', '-c', 'npm run build >/dev/null 2>&1 && ' + shlex.join(cmd)]
            p = subprocess.run([binary, '--', *cmd], cwd=checkout, env=env, capture_output=True, text=True, timeout=600)
            why = f'{p.returncode} {(p.stderr or p.stdout)[-300:]}'
        except subprocess.TimeoutExpired:
            why = 'timeout'
        if not os.path.exists(idf):
            print(r['file'], r['test'], 'no run recorded', why, file=sys.stderr)
            continue
        run = open(idf).read().strip()
        q = subprocess.run([binary, 'runs', run, 'values'], cwd=checkout, capture_output=True, text=True)
        n = 0
        for line in q.stdout.splitlines():
            if '"kind":"environment"' in line:
                continue
            try:
                rec = json.loads(line)
            except ValueError:
                continue
            if not str(rec.get('file', '')).startswith('src/'):
                continue
            rec.update(file_test=r['file'], i=r.get('i'), test=r['test'], n=r.get('n', 0), theorem=r.get('theorem'))
            out.write(json.dumps(rec) + '\n')
            n += 1
        if 'route' not in r:
            out.write(json.dumps({'tested': r['file'], 'test': r['test'], 'calls': n, 'ms': r.get('ms'),
                                  'passed': p.returncode == 0 if why != 'timeout' else None}) + '\n')
        out.flush()
        print(r['file'], r['test'][:60], n, 'calls', flush=True)
