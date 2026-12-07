"""The history backtest's report: per commit, what Lean and Node cost on the affected files and every
test whose verdicts differ.

Usage: backtest_report.py <dir of backtest-*.jsonl shards> <out.json>   (markdown on stdout)
"""
import glob, json, sys

src, out = sys.argv[1:3]
commits = {}
order = []
for f in sorted(glob.glob(f'{src}/**/*.jsonl', recursive=True)):
    for line in open(f):
        r = json.loads(line)
        c = r['commit']
        if c not in commits:
            commits[c] = {'commit': c, 'changed': r.get('changed', []), 'affected_files': r.get('affected_files', []),
                          'files': [], 'errors': []}
            order.append(c)
        if 'error' in r and r['error'] not in commits[c]['errors']:
            commits[c]['errors'].append(r['error'])
        commits[c]['files'].extend(r.get('files', []))

rows = []
differ = []
for c in order:
    d = commits[c]
    covered = [(f['file'], t) for f in d['files'] for t in f['tests'] if t['covered']]
    ran = [(f, t) for f, t in covered if t['lean'] is not None]
    missed = [(f, t) for f, t in ran if t['node'] is False and t['lean'] is True]
    false_fail = [(f, t) for f, t in ran if t['node'] is True and t['lean'] is False]
    node_fail = [(f, t) for f, t in covered if t['node'] is False]
    lean_caught = [(f, t) for f, t in ran if t['node'] is False and t['lean'] is False]
    not_run = [(f, t) for f, t in covered if t['lean'] is None]
    ir_s = sum(f['ir_changed_ms'] for f in d['files']) / 1000
    ir_all_s = sum(f['ir_all_ms'] for f in d['files']) / 1000
    lean_s = sum(f['lean_ms'] or 0 for f in d['files']) / 1000
    node_s = sum(f['node_ms'] or 0 for f in d['files']) / 1000
    for f, t in missed + false_fail:
        differ.append({'commit': c, 'file': f, 'test': t['test'], 'node': t['node'], 'lean': t['lean']})
    rows.append({'commit': c, 'changed': len(d['changed']), 'affected_files': len(d['affected_files']),
                 'covered': len(covered), 'node_failures': len(node_fail), 'lean_caught': len(lean_caught),
                 'missed': len(missed), 'false_failures': len(false_fail), 'not_run_in_lean': len(not_run),
                 'ir_changed_s': round(ir_s, 2), 'ir_all_s': round(ir_all_s, 2), 'lean_runs_s': round(lean_s, 1),
                 'lean_s': round(ir_s + lean_s, 1), 'node_s': round(node_s, 1), 'errors': d['errors']})

json.dump({'commits': rows, 'differ': differ}, open(out, 'w'), indent=1)
print('## History backtest: Lean against Node on the tests each commit affects\n')
print('Covered: tests that agreed at the pinned commit. Lean s = IR of the changed modules + Lean runs; '
      'Node s = Node wall on the same files.\n')
print('| commit | src files | affected files | covered tests | Node failures | Lean caught | missed | false failures | not run in Lean | IR changed s | Lean runs s | Lean s | Node s |')
print('|---|---|---|---|---|---|---|---|---|---|---|---|---|')
for r in rows:
    print(f"| {r['commit'][:7]} | {r['changed']} | {r['affected_files']} | {r['covered']} | {r['node_failures']} | {r['lean_caught']} | "
          f"{r['missed']} | {r['false_failures']} | {r['not_run_in_lean']} | {r['ir_changed_s']} | {r['lean_runs_s']} | {r['lean_s']} | {r['node_s']} |")
if differ:
    print('\n### Tests whose verdicts differ\n')
    for x in differ:
        print(f"- {x['commit'][:7]} {x['file']}: {x['test']} (Node {'pass' if x['node'] else 'fail'}, Lean {'pass' if x['lean'] else 'fail'})")
for r in rows:
    for e in r['errors']:
        print(f"\n{r['commit'][:7]} error: {e}")
