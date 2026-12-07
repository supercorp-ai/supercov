"""Route 1b: generalise over the functions a theorem's test calls, not over the test.

  python3 general1b.py variants <calls.jsonl> <out.jsonl>          → one line per lifted argument
  python3 general1b.py files <variants.jsonl> [shard k/n]          → the test files whose programs it needs
  python3 general1b.py run <variants.jsonl> <out.jsonl> [shard k/n] [jobs]

calls.jsonl is capture.py's: the calls each theorem's test made into src/, with their values.
Kept: plain calls (`this` undefined) of an export whose arguments are data (strings, numbers,
booleans, null, undefined, arrays, plain objects) and that made no call outside the code (no
effects: those would need the world's answers). Each string or number leaf of the arguments is
lifted to `x` in turn. Per variant, Lean files run one process each (SG_MEMWRAP, SG_LIMIT):
- the check that the model gives the captured result at the captured arguments (`#guard`; an
  error there is `unfaithful`);
- route 1 (lift): `def general (x) : {s // callOutcome P "src/…" "f" (args x) = s}`, by `js_run`
  from the program's start-up: the result for every x, as a term in x (the `trace_state` line);
- route 2 (split), when route 1 is stuck: `js_split?` explores the paths, then the same per
  path, its conditions as hypotheses; a path that pins x to one value does not count.
One JSON line per variant: its fields, result (proved | stuck | timeout | killed | unfaithful |
error | unsup), route, ms, steps, rhs (the result term), hyps, why; with route 2, split (each
path: its conditions, whether its theorem is proved, its result) and paths_proved.
"""
import json, os, re, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from general import lean_run, lean_str, mangle, pinned, shard  # noqa: E402


def plain(v):
    if isinstance(v, (str, bool)) or v is None:
        return True
    if isinstance(v, (int, float)):
        return v == v and abs(v) != float('inf')
    if isinstance(v, list):
        return all(plain(x) for x in v)
    if isinstance(v, dict):
        if v.get('$') == 'undefined':
            return True
        if v.get('$') == 'object':
            return all(isinstance(k, str) and plain(x) for k, x in v.get('props', []))
    return False


def leaves(v, at=()):
    if isinstance(v, str):
        return [(at, 'string', v)]
    if isinstance(v, (int, float)) and not isinstance(v, bool):
        return [(at, 'number', v)]
    if isinstance(v, list):
        return [l for j, x in enumerate(v) for l in leaves(x, at + (j,))]
    if isinstance(v, dict) and v.get('$') == 'object':
        return [l for j, (_, x) in enumerate(v['props']) for l in leaves(x, at + (j,))]
    return []


def flt(n):
    s = repr(float(n)) if isinstance(n, float) else str(n)
    return f'({s} : Float)' if not s.startswith('-') else f'(-{s[1:]} : Float)'


def val(v, at, x, path=()):
    """The Lean term building argument `v` (in `do`), the leaf at `at` replaced by `x`."""
    if path == at:
        return f'(.str {x})' if isinstance(v, str) else f'(.num {x})'
    if isinstance(v, str):
        return f'(.str (Str.ofString {lean_str(v)}))'
    if isinstance(v, bool):
        return '(.bool true)' if v else '(.bool false)'
    if isinstance(v, (int, float)):
        return f'(.num {flt(v)})'
    if v is None:
        return '.null'
    if isinstance(v, list):
        return f'(← newArray #[{", ".join(val(y, at, x, path + (j,)) for j, y in enumerate(v))}])'
    if v.get('$') == 'undefined':
        return '.undef'
    return ('(← newObject #[' + ', '.join(f'(Str.ofString {lean_str(k)}, {val(y, at, x, path + (j,))})'
                                         for j, (k, y) in enumerate(v['props'])) + '])')


def shape(v):
    """A captured result as a `Shape` term (`Harness.shapeOf`)."""
    if isinstance(v, str):
        return f'(.str {lean_str(v)})'
    if isinstance(v, bool):
        return f'(.bool {"true" if v else "false"})'
    if isinstance(v, (int, float)):
        return f'(.num {flt(v)})'
    if v is None:
        return '.null'
    if isinstance(v, list):
        return '(.arr [' + ', '.join(shape(y) for y in v) + '])'
    if v.get('$') == 'undefined':
        return '.undef'
    return '(.obj [' + ', '.join(f'({lean_str(k)}, {shape(y)})' for k, y in v['props']) + '])'


def variants(calls_f, out_f):
    seen = set()
    with open(out_f, 'w') as out:
        for line in open(calls_f):
            r = json.loads(line)
            if (r.get('this') or {}).get('$') != 'undefined' or not r.get('export') or r.get('effects'):
                continue
            if 'result' not in r or not plain(r['args']) or not plain(r['result']):
                continue
            for k, (at, kind, value) in enumerate(leaves(r['args'])):
                key = (r['file'], r['export'], json.dumps(r['args']), at)
                if key in seen:
                    continue
                seen.add(key)
                out.write(json.dumps({
                    'theorem': r['theorem'], 'file_test': r['file_test'], 'i': r['i'], 'test': r['test'],
                    'module': r['file'], 'export': r['export'], 'args': r['args'], 'captured': r['result'],
                    'leaf': list(at), 'kind': kind, 'value': value,
                    'variant': f"{r['file']}#{r['export']}({json.dumps(r['args'])[:200]})@{list(at)}"}) + '\n')


HEAD = """import SgTheorems.General
import SgGen.P_{m}
open JsLean JsLean.Sg JsLean.Proof
set_option maxRecDepth 100000
set_option maxHeartbeats 0
set_option js.closedRuns true
#guard callOutcome {P} {mod} {ex} (do pure #[{lit}]) == .ok (.ok {res})
"""


def source(r, route, hyps=()):
    m = mangle(r['file_test'])
    P = f'SgGen.P_{m}.prog'
    at = tuple(r['leaf'])
    ty = 'Str' if r['kind'] == 'string' else 'Float'
    call = lambda x: f"callOutcome {P} {lean_str(r['module'])} {lean_str(r['export'])} (do pure #[{', '.join(val(a, at, x, (j,)) for j, a in enumerate(r['args']))}])"
    lit = f'(Str.ofString {lean_str(r["value"])})' if r['kind'] == 'string' else flt(r['value'])
    s = HEAD.format(m=m, P=P, mod=lean_str(r['module']), ex=lean_str(r['export']),
                    lit=', '.join(val(a, at, lit, (j,)) for j, a in enumerate(r['args'])), res=shape(r['captured']))
    if route != 'lift':
        s += f"set_option js.splitFuel {os.environ.get('SG_SPLIT_FUEL', '50000')}\n"
        s += f"set_option js.splitDepth {os.environ.get('SG_SPLIT_DEPTH', '3')}\n"
    hs = ''.join(f' (h{k} : {h})' for k, h in enumerate(hyps))
    tac = {'lift': 'js_run [@exportOf]; trace_state; rfl', 'explore': 'js_split? [@exportOf]',
           'path': 'js_run [@exportOf]; trace_state; rfl'}[route]
    return s + f"""set_option trace.js.run true in
def general (x : {ty}){hs} : {{s // {call('x')} = s}} :=
  ⟨_, by simp only [callOutcome, runWith_eq]; {tac}⟩
"""


def rhs_of(out):
    """The result term `js_run` reached: the goal `trace_state` printed, `lhs = ?m`."""
    k = out.find('⊢')
    if k < 0:
        return ''
    t = out[k + 1:]
    j = t.find('= ?m')
    return re.sub(r'\s+', ' ', t[:j] if j >= 0 else t[:600]).strip()


def one(r, d):
    tag = f'c{abs(hash(r["variant"]))}'
    res, ms, steps, why, out = lean_run(source(r, 'lift'), d, tag)
    rhs = rhs_of(out) if res == 'proved' else ''
    if res == 'proved' and rhs.startswith('Except.error'):
        res = 'unsup'
    o = dict(r, result=res, route='lift' if res == 'proved' else None, ms=ms, steps=steps, rhs=rhs[:800], why=why[:600])
    if res not in ('stuck', 'error') or os.environ.get('SG_NO_SPLIT'):
        return o
    eres, ems, _, ewhy, eout = lean_run(source(r, 'explore'), d, tag + 'e')
    paths = []
    for line in eout.splitlines():
        k = line.find('{"conds"')
        if k >= 0:
            try:
                paths.append(json.loads(line[k:]))
            except ValueError:
                pass
    o['split'] = {'result': eres, 'ms': ems, 'paths': paths, 'why': '' if paths else ewhy[:400]}
    # a path that ran to its result leaves `result = ?m` (route 1b states the result, it does not
    # close the goal)
    for n, p in enumerate(q for q in paths if '?m' in q['ending']):
        if any(pinned(c) for c in p['conds']) or any('⋯' in c or '✝' in c for c in p['conds']):
            p['pinned'] = True
            continue
        pres, pms, _, pwhy, pout = lean_run(source(r, 'path', p['conds']), d, f'{tag}p{n}')
        p.update(theorem=pres, ms=pms, why=pwhy[:300])
        p['rhs'] = rhs_of(pout)[:400]
        if pres == 'proved' and not p['rhs'].startswith('Except.error'):
            # every path is a theorem of its own; the variant counts once any is proved
            if o['result'] != 'proved':
                o.update(result='proved', route='split', hyps=p['conds'], rhs=p['rhs'])
            o['ms'] += pms
    o['ms'] += ems
    o['paths_proved'] = sum(1 for p in paths if p.get('theorem') == 'proved')
    return o


def main():
    cmd = sys.argv[1]
    if cmd == 'variants':
        variants(sys.argv[2], sys.argv[3])
        return
    rows = [json.loads(l) for l in open(sys.argv[2]) if l.strip()]
    if cmd == 'files':
        print(' '.join(sorted({r['file_test'] for r in shard(rows, sys.argv[3] if len(sys.argv) > 3 else '')})))
        return
    import tempfile, concurrent.futures as cf
    out = sys.argv[3]
    mine = shard(rows, sys.argv[4] if len(sys.argv) > 4 else '')
    jobs = int(sys.argv[5]) if len(sys.argv) > 5 else 1
    d = tempfile.mkdtemp()
    with open(out, 'a') as f, cf.ThreadPoolExecutor(jobs) as ex:
        for res in ex.map(lambda r: one(r, d), mine):
            f.write(json.dumps(res) + '\n')
            f.flush()
            print(res['variant'][:120], res['result'], res.get('route'), res['ms'], flush=True)


if __name__ == '__main__':
    main()
