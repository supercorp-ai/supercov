"""What a test run costs per commit: translating the affected test files' modules (the translator
writes each module's deep IR as it goes) plus their runs.

Usage: cost.py <base.jsonl> <next.jsonl> <results dir> <node tests.jsonl> <changed files>

`base.jsonl` / `next.jsonl`: run.sh with IR_ONLY at the base commit and at the next one (per test
file: its modules' generated Lean hashes and what translating each, with its IR, took). A test
file is affected when the set of modules it links changed. The cost at the next commit is
translating each changed module once (its IR; every other module's IR is byte-identical at both
commits, `hash`, so it is reused) plus the affected files' runs (`lean_ms`: loading the program and
its IR, and running; nothing is compiled). Re-translating every affected file whole, as run.sh
does today, is shown beside it.
"""
import collections, glob, json, os, sys

base_p, next_p, results, node_p, changed = sys.argv[1:6]
base = {r['file']: r for r in map(json.loads, filter(str.strip, open(base_p)))}
nxt = {r['file']: r for r in map(json.loads, filter(str.strip, open(next_p)))}
node_ms = collections.Counter()
for l in open(node_p):
    r = json.loads(l)
    node_ms[r['file']] += r.get('ms') or 0

runs = {}
for p in glob.glob(os.path.join(results, '*.out')):
    for line in open(p):
        if line.startswith('{'):
            r = json.loads(line)
            runs[r['file']] = r
            break
def sec(ms):
    return f'{ms / 1000:.1f} s' if ms < 100000 else f'{ms / 1000:.0f} s'


def modules(rs):
    out = {}
    for r in rs:
        for m in r['modules']:
            out[m['hash']] = m
    return out


print('### Cost per commit: translation (with IR) and runs\n')
print(f'Changed at the next commit: {changed}\n')
bu, nu = modules(base.values()), modules(nxt.values())
new = {h: m for h, m in nu.items() if h not in bu}
print('| | modules | Lean bytes | translation + IR, per module (sum) |')
print('|---|---:|---:|---:|')
print(f"| every module once | {len(bu)} | {sum(m['bytes'] for m in bu.values()) / 1e6:.1f} MB | "
      f"{sec(sum(m['micros'] for m in bu.values()) / 1000)} |")
print(f"| changed at the next commit | {len(new)} | {sum(m['bytes'] for m in new.values()) / 1e3:.0f} kB | "
      f"{sec(sum(m['micros'] for m in new.values()) / 1000)} |")
print('\nChanged modules: ' + (', '.join(sorted(f"`{m['name']}`" for m in new.values())) or 'none') + '\n')

hashes = lambda r: {m['hash'] for m in r['modules']}
affected = sorted(f for f in nxt if f in base and hashes(nxt[f]) != hashes(base[f]))
whole = sum(nxt[f]['translate_ms'] for f in affected)
translate = sum(m['micros'] for m in new.values()) / 1000
run_aff = [runs[f]['lean_ms'] for f in affected if f in runs and runs[f].get('lean_ms') is not None]
missing_runs = [f for f in affected if f not in runs]
aff_node = sum(node_ms[f] for f in affected)
total = translate + sum(run_aff)
print(f'- Affected test files (linked modules changed): {len(affected)} of {len(nxt)}; their Node time: {sec(aff_node)}.')
print(f'- Cost at the next commit: translating the {len(new)} changed modules once (with IR) {sec(translate)} + '
      f'the affected files\' runs {sec(sum(run_aff))} ({len(run_aff)} runs) = **{sec(total)}**'
      + (f' ({len(missing_runs)} affected files without a run)' if missing_runs else '') + '.')
print(f'- Re-translating each affected file whole instead (run.sh today, wall): {sec(whole)}, '
      f'{sec(whole + sum(run_aff))} with the runs.')
verdict = 'passes' if total < aff_node else 'fails'
print(f'- Criterion 1 (translate + run < Node time of the affected tests): **{verdict}** '
      f'({sec(total)} vs {sec(aff_node)}).\n')

if runs:
    print('#### Slowest runs\n')
    print('Lean ms is the whole Lean side of a file (loading the program and its IR, running); load ms '
          'is reading the IR, run ms the run alone.\n')
    print('| file | Node ms | Lean ms | load ms | run ms | agree/Node tests |')
    print('|---|---:|---:|---:|---:|---|')
    for f in sorted(runs, key=lambda f: -(runs[f].get('lean_ms') or 0))[:25]:
        d = runs[f]
        print(f"| {f} | {d.get('node_ms')} | {d.get('lean_ms')} | {d.get('load_ms')} | {d.get('run_ms')} | {d.get('agree')}/{d.get('node_tests')} |")
