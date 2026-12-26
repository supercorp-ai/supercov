"""ahead.py <project dir> <edited file> <rounds> <name=binary[;VARIABLE=value]>...

`go test` plain, with -cover, and under each Supercov variant, in turns after edits of two kinds, one kind after the other:
  end    a new function at the end of the file: shifts no line
  shift  the same, and comment lines above everything: shifts every line
Then what the variant named `ahead` started, and whether each output it gave is the one Go's own tool makes.
"""
import os, shutil, subprocess, sys, time, statistics
root, edited, rounds = os.path.abspath(sys.argv[1]), sys.argv[2], int(sys.argv[3])
test = ['go', 'test', '-count=1', './...']
variants = {'plain': (test, {}), 'native': (['go', 'test', '-count=1', '-coverprofile=cover.out', './...'], {})}
for a in sys.argv[4:]:
    name, said = a.split('=', 1); path, *more = said.split(';')
    variants[name] = ([path, *test], dict(m.split('=', 1) for m in more))
place = {}
for name in variants:
    place[name] = f'{root}-{name}'
    shutil.copytree(root, place[name], symlinks=True)
text = open(os.path.join(root, edited)).read()
stamp = int(time.time()) % 1000000
n = 0
def edit(name, kind):
    global n
    n += 1
    new = text + f'\nfunc supercovEdited() int {{ return {stamp * 1000 + n} }}\n'
    if kind == 'shift':
        new = f'// edited {n}\n' * (n % 7 + 1) + '\n' + new
    open(os.path.join(place[name], edited), 'w').write(new)
failed = {name: 0 for name in variants}
def run(name, env=None):
    command, own = variants[name]
    began = time.time()
    done = subprocess.run(command, cwd=place[name], capture_output=True, text=True, env={**os.environ, **own, **(env or {})})
    took = time.time() - began
    if done.returncode:
        failed[name] += 1
        if failed[name] == 1: print('exit', done.returncode, name, done.stdout[-900:], done.stderr[-900:])
    return took, done
for name in variants:
    cold = [round(run(name)[0], 2) for _ in range(2)]
    # the first edits only note what Go asks for
    for _ in range(2):
        edit(name, 'end'); cold.append(round(run(name)[0], 2))
    print('first runs', name, cold)
taken = {}
for kind in ('end', 'shift'):
    for name in variants:
        taken[name, kind] = []
        edit(name, kind); run(name)
    for r in range(rounds):
        names = list(variants)
        names = names[r % len(names):] + names[:r % len(names)]
        for name in names:
            edit(name, kind)
            taken[name, kind].append(run(name)[0])
    print(kind.ljust(6), '  '.join(f'{name} {statistics.median(taken[name, kind]):.3f}' for name in variants))
    for one in list(variants)[2:]:
        said = []
        for other in ('native', 'before'):
            if other == one or other not in variants: continue
            d = [x - y for x, y in zip(taken[one, kind], taken[other, kind])]
            said.append(f'- {other}: {statistics.median(d):+.3f} (mean {statistics.mean(d):+.3f} ± {statistics.stdev(d) / len(d) ** .5:.3f}, {sum(x < 0 for x in d)} of {len(d)} below)')
        print(f'   {one:8}', '   '.join(said))
print('failed runs', {k: v for k, v in failed.items() if v})
def shown(path, only=None, most=400):
    lines = sorted((int(l.split(' ', 1)[0]), l.split(' ', 1)[1].strip()) for l in open(path))
    first = lines[0][0]
    for t, what in lines[:most]:
        if only is None or what.split(' ', 1)[0] in only:
            print(f'{(t - first) / 1000:9.1f} ms  {what[:150]}')
trace = os.path.join(os.path.dirname(root), 'trace.txt')
for name in ('ahead', 'nice'):
    if name not in variants: continue
    for kind in ('end', 'shift'):
        edit(name, kind); run(name)
        if os.path.exists(trace): os.remove(trace)
        edit(name, kind)
        took, done = run(name, {'SUPERCOV_GO_AHEAD_TRACE': trace})
        print(f'--- {name} {kind}: {took:.3f} s', [l for l in (done.stdout + done.stderr).splitlines() if 'timings' in l])
        shown(trace)
same = different = 0
for r in range(4):
    if os.path.exists(trace): os.remove(trace)
    edit('ahead', ('end', 'end', 'shift', 'shift')[r])
    run('ahead', {'SUPERCOV_GO_AHEAD_TRACE': trace, 'SUPERCOV_GO_AHEAD_VERIFY': '1'})
    lines = [l.split(' ', 1)[1] for l in open(trace)]
    same += sum(l.startswith('SAME') for l in lines)
    for l in lines:
        if l.startswith('DIFFERENT'):
            different += 1; print(l.strip())
print(f'verified: {same} the same as Go\'s, {different} different')
