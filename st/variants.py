"""variants.py <project dir> <edited file> <rounds> <kinds> <name=binary[;VARIABLE=value][;+go test flag]>...

`go test` plain, with -cover, and under each variant, in turns after edits: wall and processor time of the whole command."""
import os, shutil, statistics, subprocess, sys, time
root, edited, rounds, kinds = os.path.abspath(sys.argv[1]), sys.argv[2], int(sys.argv[3]), sys.argv[4].split(',')
variants = {'plain': (['go', 'test', '-count=1', './...'], {}), 'native': (['go', 'test', '-count=1', '-coverprofile=cover.out', './...'], {})}
for a in sys.argv[5:]:
    name, said = a.split('=', 1); path, *more = said.split(';')
    flags = [m[1:] for m in more if m.startswith('+')]
    test = ['go', 'test', '-count=1', *flags, './...']
    variants[name] = ([path, *test] if path else test, dict(m.split('=', 1) for m in more if not m.startswith('+')))
place = {}
for name in variants:
    place[name] = f'{root}-{name}'; shutil.copytree(root, place[name], symlinks=True)
text = open(os.path.join(root, edited)).read()
stamp = (int(time.time()) % 1000000) * 1000
n = 0; lines = {name: 0 for name in variants}
def edit(name, kind):
    global n; n += 1
    new = text + f'\nfunc supercovEdited() int {{ return {stamp + n} }}\n'
    if kind == 'shift':
        lines[name] = lines[name] % 9 + 1
        new = f'// edited {n}\n' * lines[name] + '\n' + new
    open(os.path.join(place[name], edited), 'w').write(new)
failed = {}
def run(name):
    command, own = variants[name]
    began = time.time()
    with open(os.devnull, 'w') as null: p = subprocess.Popen(command, cwd=place[name], stdout=null, stderr=null, env={**os.environ, **own})
    _, status, usage = os.wait4(p.pid, 0)
    if status: failed[name] = failed.get(name, 0) + 1
    return time.time() - began, usage.ru_utime + usage.ru_stime
for name in variants:
    for _ in range(2): run(name)
    for _ in range(2): edit(name, 'end'); run(name)
for kind in kinds:
    took = {name: [] for name in variants}
    for name in variants: edit(name, kind); run(name)
    for r in range(rounds):
        names = list(variants); names = names[r % len(names):] + names[:r % len(names)]
        for name in names: edit(name, kind); took[name].append(run(name))
    print(kind)
    base = [n for n in ('native', 'before') if n in variants]
    for name in variants:
        said = []
        for other in base:
            if other == name: continue
            d = [a[0] - b[0] for a, b in zip(took[name], took[other])]
            said.append(f'- {other}: {statistics.median(d):+.3f} (mean {statistics.mean(d):+.3f} ± {statistics.stdev(d) / len(d) ** .5:.3f}, {sum(x < 0 for x in d)} of {len(d)} below)')
        print(f'  {name:10} {statistics.median(t for t, _ in took[name]):.3f} s  processor {statistics.median(c for _, c in took[name]):.2f} s   ', '   '.join(said))
print('failed runs', failed)
