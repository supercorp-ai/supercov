"""What the deep embedding costs per commit, and how its runs compare with compiled modules.

Usage: deep_cost.py <cold.jsonl> <warm.jsonl> <deep results dir> <node tests.jsonl> <changed files>
                    [<compiled report.json> [<compiled sample results dir>]]

`cold.jsonl` / `warm.jsonl`: run.sh with DEEP=1 COMPILE_ONLY at the base commit on an empty IR
cache, then at the next commit on that cache (only modules whose generated Lean changed are
converted again). A test file is affected when the set of modules it links changed. Its cost at
the next commit is the IR conversion of the changed modules (once, shared) plus its run
(`lean_ms`: loading the program and its IR, and running; nothing is compiled).
"""
import collections, glob, json, os, sys

cold_p, warm_p, results, node_p, changed = sys.argv[1:6]
compiled_p = sys.argv[6] if len(sys.argv) > 6 else None
cold = {r['file']: r for r in map(json.loads, filter(str.strip, open(cold_p)))}
warm = {r['file']: r for r in map(json.loads, filter(str.strip, open(warm_p)))}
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
compiled = {}
if compiled_p and os.path.exists(compiled_p):
    compiled = {r['file']: r for r in json.load(open(compiled_p))['files']}
# Compiled runs measured again with their run time (the sample job): they replace the report's.
samples = set()
sample_dir = sys.argv[7] if len(sys.argv) > 7 else None
if sample_dir:
    for p in glob.glob(os.path.join(sample_dir, '*.out')):
        for line in open(p):
            if line.startswith('{'):
                r = json.loads(line)
                compiled[r['file']] = r
                samples.add(r['file'])
                break


def sec(ms):
    return f'{ms / 1000:.1f} s' if ms < 100000 else f'{ms / 1000:.0f} s'


def uniq(rs):
    out = {}
    for r in rs:
        for m in r['modules']:
            if m['compiled']:
                out[m['hash']] = m
    return out


print('### Deep embedding: IR instead of compiled modules\n')
print(f'Changed at the next commit: {changed}\n')
cu, wu = uniq(cold.values()), uniq(warm.values())
print('| | modules | Lean bytes | conversion (wall) |')
print('|---|---:|---:|---:|')
print(f"| cold: every module converted once | {len(cu)} | {sum(m['bytes'] for m in cu.values()) / 1e6:.1f} MB | "
      f"{sec(sum(r['convert_ms'] for r in cold.values() if r['converted']))} |")
print(f"| next commit: converted again | {len(wu)} | {sum(m['bytes'] for m in wu.values()) / 1e3:.0f} kB | "
      f"{sec(sum(r['convert_ms'] for r in warm.values() if r['converted']))} |")
print('\nConverted again: ' + (', '.join(sorted(f"`{m['name']}`" for m in wu.values())) or 'none') + '\n')
print('Conversion wall time includes starting the converter (Lean\'s parser and environment, ~2 s) '
      'once per test file that had a miss.\n')

hashes = lambda r: {m['hash'] for m in r['modules']}
affected = sorted(f for f in warm if f in cold and hashes(warm[f]) != hashes(cold[f]))
regen = sum(r['convert_ms'] for r in warm.values() if r['converted'])
run_aff = [runs[f]['lean_ms'] for f in affected if f in runs and runs[f].get('lean_ms') is not None]
missing_runs = [f for f in affected if f not in runs]
aff_node = sum(node_ms[f] for f in affected)
total = regen + sum(run_aff)
print(f'- Affected test files (linked modules changed): {len(affected)} of {len(warm)}; their Node time: {sec(aff_node)}.')
print(f'- Deep cost at the next commit: IR conversion {sec(regen)} + runs of the affected files '
      f'{sec(sum(run_aff))} ({len(run_aff)} runs) = **{sec(total)}**'
      + (f' ({len(missing_runs)} affected files without a run)' if missing_runs else '') + '.')
verdict = 'passes' if total < aff_node else 'fails'
print(f'- Criterion 1 (recompile + run < Node time of the affected tests): **{verdict}** '
      f'({sec(total)} vs {sec(aff_node)}).\n')

if runs:
    print('#### Runs: deep vs compiled vs Node\n')
    print('| | files | Node tests | agree | Lean ms (sum) | Node ms (sum) |')
    print('|---|---:|---:|---:|---:|---:|')
    both = [f for f in runs if f in compiled]
    for label, src in [('deep', runs), ('compiled', compiled)]:
        rs = [src[f] for f in both]
        print(f"| {label} | {len(rs)} | {sum(r.get('node_tests') or 0 for r in rs)} | {sum(r.get('agree') or 0 for r in rs)} | "
              f"{sum(r.get('lean_ms') or 0 for r in rs)} | {sum(r.get('node_ms') or 0 for r in rs)} |")
    diff = [f for f in both if (runs[f].get('agree'), runs[f].get('differ')) != (compiled[f].get('agree'), compiled[f].get('differ'))]
    print(f'\nFiles whose outcome differs between the two embeddings: {len(diff)}' +
          (': ' + ', '.join(f"`{f}` (deep {runs[f].get('agree')}/{runs[f].get('differ')}, compiled {compiled[f].get('agree')}/{compiled[f].get('differ')})" for f in sorted(diff)[:20]) if diff else '') + '\n')
    print('Lean ms is the whole Lean side of a file (elaborating the harness, loading, running); '
          'run ms is the run alone (after loading), load ms reading the IR.\n')
    print('| file | Node ms | compiled Lean ms | compiled run ms | deep Lean ms | deep load ms | deep run ms | deep agree/Node tests |')
    print('|---|---:|---:|---:|---:|---:|---:|---|')
    for f in sorted(both, key=lambda f: (f not in samples, -(compiled[f].get('lean_ms') or 0)))[:25]:
        c, d = compiled[f], runs[f]
        print(f"| {f} | {d.get('node_ms')} | {c.get('lean_ms')} | {c.get('run_ms')} | {d.get('lean_ms')} | {d.get('load_ms')} | {d.get('run_ms')} | {d.get('agree')}/{d.get('node_tests')} |")
