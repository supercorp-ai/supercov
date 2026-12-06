"""The per-commit proof-cost table from history.sh's results: python3 history-table.py <dir>"""
import json, os, sys

rows = []
for f in sorted(os.listdir(sys.argv[1])):
    if f.endswith('.json'):
        try: rows.append(json.load(open(os.path.join(sys.argv[1], f))))
        except json.JSONDecodeError: pass
ok = [r for r in rows if not r.get('error')]
print('### Theorem cost per supergateway commit\n')
print(f'{len(ok)} commits ({len(rows) - len(ok)} failed to run).\n')
print('| commit | unaffected | re-checked | broken | kernel failed | broken & test fails | broken, test passes | test fails, theorem holds | own test accepts break | hash s | build s | kernel s | Node s |')
print('|---|---|---|---|---|---|---|---|---|---|---|---|---|')
tot = dict(hash=0, build=0, kernel=0, node=0)
for r in ok:
    build = r['build_parent_s'] + r['build_commit_s']
    tot['hash'] += r['hash_s']; tot['build'] += build; tot['kernel'] += r['kernel_theorem_s']; tot['node'] += r['node_s']
    print(f"| {r['commit'][:7]} | {r['unaffected']} | {r['rechecked']} | {r['broken']} | {r['kernel_failed']} | "
          f"{r['broken_where_test_fails']} | {r['broken_test_passes']} | {r['test_fails_theorem_holds']} | "
          f"{r['broken_own_test_accepts']} | {r['hash_s']:.1f} | {build:.0f} | {r['kernel_theorem_s']:.1f} | {r['node_s']:.2f} |")
n = max(1, len(ok))
print(f"\nPer commit on average: fingerprints {tot['hash']/n:.1f} s, builds {tot['build']/n:.0f} s, "
      f"kernel re-checks {tot['kernel']/n:.1f} s (theorem-seconds), Node for the same tests {tot['node']/n:.2f} s.")
zero = sum(1 for r in ok if r['unaffected'] == r['theorems'])
print(f"Commits needing no proof work: {zero}/{len(ok)}.")

# repairs (repair.py): broken theorems whose new behaviour the commit's own tests accept
reps = []
for f in sorted(os.listdir(sys.argv[1])):
    if f.startswith('repairs-') and f.endswith('.jsonl'):
        reps += [json.loads(l) for l in open(os.path.join(sys.argv[1], f)) if l.strip()]
if reps:
    print('\n### Repairs\n')
    print('| commit | test | mechanical (own test) | model | attempts | in tok | out tok | cache read | $ | min | lines |')
    print('|---|---|---|---|---|---|---|---|---|---|---|')
    tot = dict(d=0.0, m=0.0, ok=0, mech=0)
    for r in reps:
        m = r.get('repair') or {}
        tot['d'] += m.get('dollars', 0); tot['m'] += m.get('minutes', 0)
        tot['ok'] += bool(m.get('ok')); tot['mech'] += bool(r['mechanical'].get('ok'))
        print(f"| {r['commit'][:7]} | {r['file'].split('/')[-1]}:{r['i']} | {r['mechanical'].get('ok')} | "
              f"{m.get('model', '-')}: {m.get('ok', '-')} | {m.get('attempts', '-')} | {m.get('input_tokens', '-')} | "
              f"{m.get('output_tokens', '-')} | {m.get('cache_read_tokens', '-')} | {m.get('dollars', '-')} | "
              f"{m.get('minutes', '-')} | {m.get('lines_changed', '-')} |")
    print(f"\n{len(reps)} repairs: {tot['mech']} mechanical (the commit's own test is a theorem), "
          f"{tot['ok']} by the model, ${tot['d']:.2f} and {tot['m']:.0f} min in all.")
    print(f"Proof cost per commit including repairs: model ${tot['d']/n:.3f}, repair minutes {tot['m']/n:.1f}.")
