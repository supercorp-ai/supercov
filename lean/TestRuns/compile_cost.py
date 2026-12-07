"""What recompiling translated tests costs after a source change.

Usage: compile_cost.py <cold.jsonl> <warm.jsonl> <node tests.jsonl> <changed files, comma-separated>

`cold.jsonl` is `run.sh` with COMPILE_ONLY at the base commit on an empty module cache (every
module compiled once, the first test file that needs it pays); `warm.jsonl` is the same at the
next commit on that cache: only modules whose generated Lean changed compile again. Every run
also elaborates its Program (the link of the modules), which no cache keeps.
"""
import collections, json, sys

cold_path, warm_path, node_path, changed = sys.argv[1:5]
cold = [json.loads(l) for l in open(cold_path) if l.strip()]
warm = [json.loads(l) for l in open(warm_path) if l.strip()]

node_ms = collections.Counter()
for l in open(node_path):
    r = json.loads(l)
    node_ms[r['file']] += r.get('ms') or 0


def kind(name):
    if '_node_modules_' in name:
        return 'packages'
    if '___shims_' in name:
        return 'shims'
    return 'project'


def unique(runs):
    out = {}
    for r in runs:
        for m in r['modules']:
            if m['compiled'] and m['ms'] is not None:
                out[m['hash']] = m
    return out


def sec(ms):
    return f'{ms / 1000:.0f} s' if ms >= 10000 else f'{ms / 1000:.1f} s'


base = unique(cold)
print('### Compile cost of translated tests\n')
print(f'Changed at the next commit: {changed}\n')
print('| | modules | Lean bytes | compile (CPU) |')
print('|---|---:|---:|---:|')
by_kind = collections.defaultdict(list)
for m in base.values():
    by_kind[kind(m['name'])].append(m)
for k in ['project', 'packages', 'shims']:
    ms = by_kind[k]
    print(f"| cold: {k} | {len(ms)} | {sum(m['bytes'] for m in ms) / 1e6:.1f} MB | {sec(sum(m['ms'] for m in ms))} |")
print(f"| cold: all | {len(base)} | {sum(m['bytes'] for m in base.values()) / 1e6:.1f} MB | {sec(sum(m['ms'] for m in base.values()))} |")
print(f"| Program elaboration, every file once | {len(cold)} | {sum(r['program_bytes'] for r in cold) / 1e6:.1f} MB | {sec(sum(r['program_ms'] for r in cold))} |")

new = unique(warm)
# A file is affected when the set of modules it links changed (not only when it was the first
# to compile a changed module).
cold_sets = {r['file']: {m['hash'] for m in r['modules']} for r in cold}
affected = [r for r in warm if r['file'] in cold_sets and {m['hash'] for m in r['modules']} != cold_sets[r['file']]]
names = sorted({m['name'] for m in new.values()})
print(f"| next commit: recompiled modules | {len(new)} | {sum(m['bytes'] for m in new.values()) / 1e6:.2f} MB | {sec(sum(m['ms'] for m in new.values()))} |")
print(f"| next commit: Program elaboration of affected files | {len(affected)} | | {sec(sum(r['program_ms'] for r in affected))} |")
print()
print('Recompiled modules: ' + (', '.join(f'`{n}`' for n in names) if names else 'none') + '\n')
aff_node = sum(node_ms[r['file']] for r in affected)
inc = sum(m['ms'] for m in new.values()) + sum(r['program_ms'] for r in affected)
print(f'- Affected test files: {len(affected)} of {len(warm)}; their Node time: {sec(aff_node)}.')
print(f'- Incremental Lean cost (recompiled modules + their Programs): {sec(inc)}; '
      f'cold: {sec(sum(m["ms"] for m in base.values()) + sum(r["program_ms"] for r in cold))}.')
top = sorted(base.values(), key=lambda m: -m['ms'])[:10]
print('\nSlowest modules to compile (cold):\n')
for m in top:
    print(f"- `{m['name']}`: {sec(m['ms'])}, {m['bytes'] / 1e3:.0f} kB")
