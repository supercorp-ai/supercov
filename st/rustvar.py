"""rustvar.py <project dir> <edited file> <rounds> <kinds> <test command> <native command> <supercov binary>...

`cargo test` plain, `cargo llvm-cov`, and Supercov in turns after edits, each with incremental compilation on and off,
and with full debug information, line tables only and none. Wall and processor time of the whole command."""
import json, os, re, shutil, statistics, subprocess, sys, time
root, edited, rounds, kinds, test, native, binary = os.path.abspath(sys.argv[1]), sys.argv[2], int(sys.argv[3]), sys.argv[4].split(','), sys.argv[5], sys.argv[6], sys.argv[7]
variants = {}
for inc in os.environ.get('INCREMENTAL', '1,0').split(','):
    base = {'CARGO_INCREMENTAL': inc}
    variants[f'plain-i{inc}'] = (test, base)
    variants[f'native-i{inc}'] = (native, base)
    variants[f'supercov-i{inc}'] = (f'{binary} -- {test}', base)
    variants[f'limited-i{inc}'] = (f'{binary} -- {test}', {**base, 'CARGO_PROFILE_DEV_DEBUG': '1'})
    variants[f'lines-i{inc}'] = (f'{binary} -- {test}', {**base, 'CARGO_PROFILE_DEV_DEBUG': 'line-tables-only'})
place = {}
for name in variants:
    place[name] = f'{root}-{name}'; shutil.copytree(root, place[name], symlinks=True)
text = open(os.path.join(root, edited)).read()
stamp = (int(time.time()) % 1000000) * 1000
n = 0; lines = {name: 0 for name in variants}
def edit(name, kind):
    global n; n += 1
    new = text + f'\n#[allow(dead_code)]\nfn supercov_edited() -> i64 {{ {stamp + n} }}\n'
    if kind == 'shift':
        lines[name] = lines[name] % 9 + 1
        at = new.index('\n', new.index('\n', len(new) // 5)) + 1
        # above the first item that begins a line in the file's second fifth
        found = re.compile(r'^(?:pub |fn |impl|struct |enum |const |static |mod |use |#\[|///)', re.M).search(new, at)
        at = found.start() if found else 0
        new = new[:at] + f'// edited {n}\n' * lines[name] + '\n' + new[at:]
    open(os.path.join(place[name], edited), 'w').write(new)
failed = {}; phases = {}
def run(name, note=None):
    command, own = variants[name]
    began = time.time()
    log = open(f'{root}-{name}.log', 'wb')
    p = subprocess.Popen(command, shell=True, cwd=place[name], stdout=log, stderr=log, env={**os.environ, 'SUPERCOV_PHASE_TIMING': '1', **own})
    _, status, usage = os.wait4(p.pid, 0); took = time.time() - began; log.close()
    said = open(f'{root}-{name}.log', errors='replace').read()
    if status:
        failed[name] = failed.get(name, 0) + 1
        if failed[name] == 1: print(name, 'failed:', said[-1500:])
    found = re.search(r'timings (.*)', said)
    if note is not None and found:
        note.append({k: float(v) for k, v in re.findall(r'(\w+)=([\d.]+)', found.group(1))})
    return took, usage.ru_utime + usage.ru_stime
print('first run', {name: round(run(name)[0], 2) for name in variants}, flush=True)
if len(failed) > 2: sys.exit('most variants fail')
for name in variants:
    run(name)
    for _ in range(2): edit(name, 'end'); run(name)
for kind in kinds:
    took = {name: [] for name in variants}; notes = {name: [] for name in variants}
    for name in variants:
        if kind != 'warm': edit(name, kind)
        run(name)
    for r in range(rounds):
        names = list(variants); names = names[r % len(names):] + names[:r % len(names)]
        for name in names:
            if kind != 'warm': edit(name, kind)
            took[name].append(run(name, notes[name]))
    print(kind)
    for name in variants:
        said = []
        inc = name[-3:]
        for other in ('native', 'supercov'):
            other += inc
            if other == name: continue
            d = [a[0] - b[0] for a, b in zip(took[name], took[other])]
            said.append(f'- {other}: {statistics.median(d):+.3f} (mean {statistics.mean(d):+.3f} ± {statistics.stdev(d) / len(d) ** .5:.3f}, {sum(x < 0 for x in d)} of {len(d)} below)')
        where = {k: round(statistics.median(x[k] for x in notes[name])) for k in (notes[name][0] if notes[name] else {})}
        print(f'  {name:12} {statistics.median(t for t, _ in took[name]):.3f} s  processor {statistics.median(c for _, c in took[name]):.2f} s   ', '   '.join(said), '  ', ' '.join(f'{k} {v}' for k, v in where.items() if v), flush=True)
print('failed runs', failed)
