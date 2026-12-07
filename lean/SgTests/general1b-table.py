"""Route 1b's table (general1b.py's JSON lines):
  python3 general1b-table.py <general1b.jsonl> <routes.jsonl>
A theorem generalises when, for some call its test makes into src/, some literal argument is
proved for every value: the function's result as a term in it (route 1b lift), or per path with
the path's condition as hypothesis (route 2), the path not pinning the value."""
import collections, json, statistics as st, sys

rows = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
thms = [r for r in map(json.loads, open(sys.argv[2])) if r['route'] != 'not']
proved = [r for r in rows if r['result'] == 'proved']
gen = {r['theorem'] for r in proved}
print(f"### Route 1b: {len(gen)} of {len(thms)} theorems ({100 * len(gen) / max(1, len(thms)):.0f}%) "
      f"have a function they call proved for every value of an argument\n")
print(f"- variants (a call, one literal argument lifted): {len(rows)} over {len({r['theorem'] for r in rows})} theorems, "
      f"{len({(r['module'], r['export']) for r in rows})} functions")
print('- results:', dict(collections.Counter(r['result'] for r in rows)))
print('- proved by route:', dict(collections.Counter(r['route'] for r in proved)))
for kind in ('string', 'number'):
    k = [r for r in rows if r['kind'] == kind]
    print(f"- {kind}: {sum(1 for r in k if r['result'] == 'proved')} of {len(k)} proved")
if proved:
    print(f"- time per variant (lean process, proved): median {st.median(r['ms'] for r in proved) / 1000:.1f} s, "
          f"max {max(r['ms'] for r in proved) / 1000:.0f} s; js_run steps median {st.median(r.get('steps', 0) for r in proved):.0f}")
    dep = [r for r in proved if ' x' in ' ' + r['rhs'].replace('(', ' ')]
    print(f"- results that do not depend on the value: {len(proved) - len(dep)}; theorems with a result that does: "
          f"{len({r['theorem'] for r in dep})}")
print('\n| function | variants | proved | route 2 | other | example result (term in x) |\n|---|---|---|---|---|---|')
by = collections.defaultdict(list)
for r in rows:
    by[(r['module'], r['export'])].append(r)
for (m, e), v in sorted(by.items()):
    c = collections.Counter(r['result'] for r in v)
    ex = next((r['rhs'] for r in v if r['result'] == 'proved'), '')[:160].replace('|', '\\|')
    print(f"| {m.split('/')[-1]} {e} | {len(v)} | {c['proved']} | {sum(1 for r in v if r.get('route') == 'split')} | "
          f"{', '.join(f'{k} {n}' for k, n in c.items() if k != 'proved')} | `{ex}` |")
