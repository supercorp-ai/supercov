"""Generalise the instance theorems: each constant a theorem's test uses, lifted to a variable
(lift.mjs), and the test proved for every value of it by symbolic evaluation (`js_run`).

  python3 general.py files <manifest.jsonl> [shard k/n]       → the variant test files of the shard
  python3 general.py run <manifest.jsonl> <out.jsonl> [shard k/n] [jobs]

`run` needs SgGen built for the shard's variants (gen.sh with SG_TESTS_FROM=<lift out dir>).
Per variant, Lean files run one process each (under SG_MEMWRAP and a timeout, SG_LIMIT seconds),
each first checking (`#guard`) that the lifted test with the constant's own value still passes:
- route 1 (lift): `∀ x, outcomeLifted P file i x = "pass"`, by `js_run`;
- route 2 (split), when route 1 is stuck or false: `js_split?` explores the paths (a case split
  where the run branches on x; SG_SPLIT_DEPTH splits, SG_SPLIT_FUEL steps between them), then
  one theorem per passing path that does not pin x to one value, its conditions as hypotheses,
  by `js_split`; the first proved one counts.
One JSON line per variant: the manifest's fields, and result: proved | stuck | false | timeout |
killed | unfaithful | error, route (lift | split), ms, steps, why, split (paths explored), hyps.
"""
import json, os, re, subprocess, sys, tempfile, time, concurrent.futures as cf

here = os.path.dirname(os.path.abspath(__file__))
lean = os.path.dirname(here)


def mangle(f):
    return re.sub(r'[^A-Za-z0-9]', '_', f[:-3])


def shard(rows, spec):
    if not spec:
        return rows
    k, n = map(int, spec.split('/'))
    return [r for j, r in enumerate(rows) if j % n == k]


def lean_str(s):
    return json.dumps(s, ensure_ascii=False)


def value(r, x):
    """The Lean value of the lifted constant: `x` a Lean term of the variable's type."""
    return f'(.str {x})' if r['kind'] == 'string' else f'(.num {x})'


def literal(r):
    if r['kind'] == 'string':
        return f'(Str.ofString {lean_str(r["value"])})'
    v = r['value'].replace('_', '')
    if re.fullmatch(r'0[xX][0-9a-fA-F]+', v):
        v = str(int(v, 16))
    return f'({float(v)!r} : Float)' if '.' in v or 'e' in v.lower() else f'({v} : Float)'


HEAD = """import SgTheorems.General
import SgGen.P_{m}
open JsLean JsLean.Sg JsLean.Proof
set_option maxRecDepth 100000
set_option maxHeartbeats 0
set_option js.closedRuns true
#guard outcomeLifted {P} {f} {i} {orig} == "pass"
"""


def source(r, route, hyps=()):
    """route 1: the theorem as it is, by `js_run`; route 2 explore: `js_split?` (each path
    reported); route 2 path: the theorem with the path's conditions as hypotheses, by `js_split`."""
    m = mangle(r['variant'])
    P, f = f'SgGen.P_{m}.prog', lean_str(r['variant'])
    ty = 'Str' if r['kind'] == 'string' else 'Float'
    s = HEAD.format(m=m, P=P, f=f, i=r['i'], orig=value(r, literal(r)))
    if route != 'lift':
        s += f"set_option js.splitFuel {os.environ.get('SG_SPLIT_FUEL', '50000')}\n"
        s += f"set_option js.splitDepth {os.environ.get('SG_SPLIT_DEPTH', '3')}\n"
    hs = ''.join(f' (h{k} : {h})' for k, h in enumerate(hyps))
    tac = {'lift': 'js_run', 'explore': 'js_split?', 'path': 'js_split'}[route]
    return s + f"""set_option trace.js.run true in
theorem general (x : {ty}){hs} : outcomeLifted {P} {f} {r['i']} {value(r, 'x')} = "pass" := by
  simp only [outcomeLifted, runWith_eq]
  {tac} [@runTest, @startTest]
"""


def lean_run(src, d, name):
    p = os.path.join(d, name + '.lean')
    open(p, 'w').write(src)
    limit = int(os.environ.get('SG_LIMIT', '600'))
    wrap = os.environ.get('SG_MEMWRAP', '').split()
    t0 = time.time()
    try:
        q = subprocess.run(wrap + ['timeout', str(limit), 'lake', 'env', 'lean', p], cwd=lean,
                           capture_output=True, text=True)
        out, code = q.stdout + q.stderr, q.returncode
    except Exception as e:  # noqa
        out, code = str(e), -1
    ms = (time.time() - t0) * 1000
    steps = [int(x) for x in re.findall(r'\[js\.run\] (\d+) steps', out)]
    if re.search(r'\.lean:7:\d+: error', out):  # the #guard line
        res = 'unfaithful'
    elif code == 124 or ms >= limit * 1000 - 2000:
        res = 'timeout'
    elif code == 0 and ': error' not in out:
        res = 'proved'
    elif 'stuck after' in out:
        res = 'stuck'
    elif 'does not pass' in out or 'unsolved goals' in out:
        res = 'false'
    elif code in (137, -9) or 'Killed' in out:
        res = 'killed'
    else:
        res = 'error'
    why = '' if res == 'proved' else re.sub(r'\s+', ' ', out.split('error:', 1)[-1])[:1200]
    return res, round(ms), sum(steps), why, out


def pinned(c):
    """A condition that fixes the variable to one value: an equality holding (not `¬`, not
    `= false`) with the variable on a side."""
    c = c.strip()
    if c.startswith('¬') or not re.search(r'\bx\b', c):
        return False
    return bool(re.search(r'==.*\)\s*=\s*true$', c) or re.fullmatch(r'\(?x\)? = .*|.* = \(?x\)?', c))


def one(r, d):
    tag = f'v{abs(hash(r["variant"]))}'
    res, ms, steps, why, _ = lean_run(source(r, 'lift'), d, tag)
    out = dict(r, result=res, route='lift' if res == 'proved' else None, ms=ms, steps=steps, why=why)
    if res not in ('stuck', 'false', 'error') or os.environ.get('SG_NO_SPLIT'):
        return out
    # route 2: explore the paths, then a theorem per passing path that does not pin the variable
    eres, ems, esteps, ewhy, eout = lean_run(source(r, 'explore'), d, tag + 'e')
    paths = []
    for line in eout.splitlines():
        k = line.find('{"conds"')
        if k >= 0:
            try: paths.append(json.loads(line[k:]))
            except ValueError: pass
    out['split'] = {'result': eres, 'ms': ems, 'paths': paths}
    if eres not in ('proved', 'error') and not paths:
        out['split']['why'] = ewhy
    for n, p in enumerate(q for q in paths if q['ending'] == 'pass'):
        if any(pinned(c) for c in p['conds']) or any('⋯' in c or '✝' in c for c in p['conds']):
            p['pinned'] = any(pinned(c) for c in p['conds'])
            continue
        pres, pms, psteps, pwhy, _ = lean_run(source(r, 'path', p['conds']), d, f'{tag}p{n}')
        p.update(theorem=pres, ms=pms, why=pwhy[:400])
        if pres == 'proved':
            out.update(result='proved', route='split', hyps=p['conds'], ms=out['ms'] + ems + pms)
            break
    return out


def main():
    cmd, man = sys.argv[1], sys.argv[2]
    rows = [json.loads(l) for l in open(man) if l.strip()]
    if cmd == 'files':
        print(' '.join(sorted({r['variant'] for r in shard(rows, sys.argv[3] if len(sys.argv) > 3 else '')})))
        return
    out = sys.argv[3]
    mine = shard(rows, sys.argv[4] if len(sys.argv) > 4 else '')
    jobs = int(sys.argv[5]) if len(sys.argv) > 5 else 1
    d = tempfile.mkdtemp()
    with open(out, 'a') as f, cf.ThreadPoolExecutor(jobs) as ex:
        for res in ex.map(lambda r: one(r, d), mine):
            f.write(json.dumps(res) + '\n')
            f.flush()
            print(res['variant'], res['result'], res.get('route'), res['ms'], flush=True)


if __name__ == '__main__':
    main()
