"""The history backtest's report: per commit, (a) Node on the full suite, (b) Node on the tests whose
reach changed, (c) Lean on those tests with the changed modules' IR, (d) Lean's verdicts against
Node's (a); and the safety number, the tests (b) skips that fail in Node.

Usage: backtest_report.py <dir of backtest-*.jsonl shards> <out.json>   (markdown on stdout)
"""
import glob, json, sys

src, out = sys.argv[1:3]
commits, order = {}, []
for f in sorted(glob.glob(f'{src}/backtest-*.jsonl')):
    for line in open(f):
        r = json.loads(line)
        c = r['commit']
        if c not in commits:
            commits[c] = {'commit': c, 'changed_modules': set(), 'data_changed': set(), 'files': [], 'errors': [], 'ir': 0}
            order.append(c)
        d = commits[c]
        if 'error' in r and r['error'] not in d['errors']:
            d['errors'].append(r['error'])
        d['changed_modules'] |= set(r.get('changed_modules', []))
        d['data_changed'] |= set(r.get('data_changed', []))
        # the changed modules are translated once per commit; every shard measures the same set
        d['ir'] = max(d['ir'], r.get('ir_changed_ms', 0) or 0)
        d['files'].extend(r.get('files', []))

rows, disagree, unsafe = [], [], []
for c in order:
    d = commits[c]
    tests = [(f, t) for f in d['files'] for t in f['tests']]
    sel = [(f, t) for f, t in tests if t['selected']]
    a_s = sum(f['a_node_ms'] or 0 for f in d['files']) / 1000
    b_s = sum(f.get('b_node_ms') or 0 for f in d['files']) / 1000
    lean_s = sum(f.get('c_lean_ms') or 0 for f in d['files']) / 1000
    # selected tests Lean gave no verdict for run in Node instead: their share of the file's (b)
    fallback_s = 0
    for f in d['files']:
        n = f['selected']
        if n:
            missing = sum(1 for t in f['tests'] if t['selected'] and t['lean_c'] is None)
            fallback_s += (f.get('b_node_ms') or 0) / 1000 * missing / n
    c_s = d['ir'] / 1000 + lean_s + fallback_s
    lean_ran = [(f, t) for f, t in sel if t['lean_c'] is not None]
    agree = [(f, t) for f, t in lean_ran if t['lean_c'] == t['node_a']]
    for f, t in lean_ran:
        if t['lean_c'] != t['node_a']:
            disagree.append({'commit': c, 'file': f['file'], 'test': t['test'], 'node': t['node_a'], 'lean': t['lean_c']})
    skipped_failing = [(f, t) for f, t in tests if not t['selected'] and t['node_a'] is False]
    for f, t in skipped_failing:
        unsafe.append({'commit': c, 'file': f['file'], 'test': t['test'], 'failed_at_parent': t['node_p'] is False})
    node_fail = sum(1 for _, t in tests if t['node_a'] is False)
    rows.append({
        'commit': c, 'changed_modules': len(d['changed_modules']), 'data_changed': sorted(d['data_changed']),
        'tests': len(tests), 'selected': len(sel), 'node_failures': node_fail,
        'a_node_s': round(a_s, 1), 'b_node_s': round(b_s, 1),
        'c_lean_s': round(c_s, 1), 'c_ir_s': round(d['ir'] / 1000, 2), 'c_lean_runs_s': round(lean_s, 1),
        'c_node_fallback_s': round(fallback_s, 1), 'lean_verdicts': len(lean_ran), 'agree': len(agree),
        'skipped_failing': len(skipped_failing), 'errors': d['errors'],
    })

json.dump({'commits': rows, 'disagree': disagree, 'skipped_failing': unsafe}, open(out, 'w'), indent=1)
tot = lambda k: round(sum(r[k] for r in rows), 1)
print('## History backtest: selection without Lean against Lean\n')
print('(a) Node, full suite. (b) Node, the tests whose reached functions or module code changed. '
      '(c) Lean on the (b) tests: IR of the changed modules + Lean runs + Node for selected tests Lean '
      'does not run. (d) Lean verdicts agreeing with Node (a).\n')
print('| commit | changed modules | tests | selected | Node failures | (a) Node full s | (b) Node selected s | (c) Lean s | IR s | Lean runs s | Node fallback s | (d) agree / Lean verdicts | skipped failing |')
print('|---|---|---|---|---|---|---|---|---|---|---|---|---|')
for r in rows:
    print(f"| {r['commit'][:7]} | {r['changed_modules']}{' + data' if r['data_changed'] else ''} | {r['tests']} | {r['selected']} | {r['node_failures']} | "
          f"{r['a_node_s']} | {r['b_node_s']} | {r['c_lean_s']} | {r['c_ir_s']} | {r['c_lean_runs_s']} | {r['c_node_fallback_s']} | "
          f"{r['agree']} / {r['lean_verdicts']} | {r['skipped_failing']} |")
print(f"| total | | {tot('tests')} | {tot('selected')} | {tot('node_failures')} | {tot('a_node_s')} | {tot('b_node_s')} | {tot('c_lean_s')} | "
      f"{tot('c_ir_s')} | {tot('c_lean_runs_s')} | {tot('c_node_fallback_s')} | {tot('agree')} / {tot('lean_verdicts')} | {tot('skipped_failing')} |")
a, b, cc = tot('a_node_s'), tot('b_node_s'), tot('c_lean_s')
print(f"\nSelection (a→b): {a} s → {b} s. Lean on the selection (b→c): {b} s → {cc} s.")
if disagree:
    print('\n### Lean verdicts differing from Node (a)\n')
    for x in disagree:
        print(f"- {x['commit'][:7]} {x['file']}: {x['test']} (Node {'pass' if x['node'] else 'fail'}, Lean {'pass' if x['lean'] else 'fail'})")
print(f"\n### Safety: tests selection skips that fail in Node ({len(unsafe)})\n")
for x in unsafe:
    print(f"- {x['commit'][:7]} {x['file']}: {x['test']}{' (failed at the parent too)' if x['failed_at_parent'] else ''}")
for r in rows:
    for e in r['errors']:
        print(f"\n{r['commit'][:7]} error: {e}")
