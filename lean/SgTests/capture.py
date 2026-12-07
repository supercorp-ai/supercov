"""The calls each theorem's test makes into the project's code, with their values (route 1b):

  python3 capture.py <supercov binary> <checkout> <routes.jsonl> <out.jsonl>

Each test of a theorem (routes.jsonl, route not "not") runs alone under
`supercov --capture-values` (Node's --test-name-pattern), so every call a run records is that
test's; `supercov runs <run> values` gives them. One JSON line per call of a `src/` function,
the capture's record with the theorem's fields added: file, i, test, n, theorem."""
import json, os, re, subprocess, sys, tempfile

binary, checkout, routes_f, out_f = sys.argv[1:5]
routes = [json.loads(l) for l in open(routes_f) if l.strip()]
work = tempfile.mkdtemp()
seen = set()
with open(out_f, 'w') as out:
    for r in routes:
        if r['route'] == 'not' or (r['file'], r['test']) in seen:
            continue
        seen.add((r['file'], r['test']))
        idf = os.path.join(work, 'id')
        if os.path.exists(idf):
            os.unlink(idf)
        pat = '^' + re.escape(r['test']) + '$'
        env = dict(os.environ, SUPERCOV_CAPTURE_VALUES='1', SUPERCOV_RUN_ID_FILE=idf)
        p = subprocess.run([binary, '--', 'node', '--import', 'tsx', '--test', '--experimental-test-module-mocks',
                            f'--test-name-pattern={pat}', r['file']], cwd=checkout, env=env,
                           capture_output=True, text=True, timeout=600)
        if not os.path.exists(idf):
            print(r['file'], r['test'], 'no run recorded', p.returncode, (p.stderr or p.stdout)[-300:], file=sys.stderr)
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
            rec.update(file_test=r['file'], i=r['i'], test=r['test'], n=r.get('n', 0), theorem=r['theorem'])
            out.write(json.dumps(rec) + '\n')
            n += 1
        out.flush()
        print(r['file'], r['test'][:60], n, 'calls', flush=True)
