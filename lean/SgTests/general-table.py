"""The generalisation table (general.py's JSON lines):
  python3 general-table.py <general.jsonl> <routes.jsonl>
A theorem generalises when at least one constant of its test is proved for every value (route 1:
lifting, no hypothesis; route 2: a path's condition as the hypothesis; route 3: a model-written
statement)."""
import collections, json, statistics as st, sys

rows = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
thms = [r for r in map(json.loads, open(sys.argv[2])) if r['route'] != 'not']
by = collections.defaultdict(list)
for r in rows:
    by[(r['file'], r['i'])].append(r)
route = lambda r: r.get('route', 'lift') if r['result'] == 'proved' else None
gen = {k: sorted({route(r) for r in v if route(r)}) for k, v in by.items()}
n_gen = sum(1 for k in gen if gen[k])
print(f"### Generalisation: {n_gen} of {len(thms)} theorems ({100 * n_gen / max(1, len(thms)):.0f}%) have a constant proved for every value\n")
print(f"- constants lifted: {len(rows)} ({dict(collections.Counter(r['kind'] for r in rows))}) over {len(by)} theorems "
      f"({len(thms) - len(by)} theorems with none liftable)")
print('- results:', dict(collections.Counter(r['result'] for r in rows)))
for kind in ('string', 'number'):
    k = [r for r in rows if r['kind'] == kind]
    print(f"- {kind}: {sum(1 for r in k if r['result'] == 'proved')} of {len(k)} proved")
pr = [r for r in rows if r['result'] == 'proved']
if pr:
    print(f"- proof time (lean process, proved): median {st.median(r['ms'] for r in pr) / 1000:.1f} s, "
          f"max {max(r['ms'] for r in pr) / 1000:.0f} s; js_run steps median {st.median(r.get('steps', 0) for r in pr):.0f}")
print('\n| theorem | constants | proved | stuck | other |\n|---|---|---|---|---|')
for (f, i), v in sorted(by.items()):
    c = collections.Counter(r['result'] for r in v)
    print(f"| {f.split('/')[-1]} {i} | {len(v)} | {c['proved']} | {c['stuck']} | "
          f"{', '.join(f'{k} {n}' for k, n in c.items() if k not in ('proved', 'stuck'))} |")
