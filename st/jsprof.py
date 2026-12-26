"""jsprof.py <out dir> <rounds> <name=dir=command>...: each command's processes under V8's CPU profiler.

Per variant: the time of each process, then of the longest one the self time by file and by function, medians of rounds."""
import collections, glob, json, os, re, shutil, statistics, subprocess, sys, time
out, rounds = os.path.abspath(sys.argv[1]), int(sys.argv[2])
os.makedirs(out, exist_ok=True)
env = dict(os.environ); base = env.get('NODE_OPTIONS', '')
def run(cwd, command, prof=None):
    e = dict(env); e['CI'] = 'true'
    if prof: e['NODE_OPTIONS'] = f'{base} --cpu-prof --cpu-prof-interval=250 --cpu-prof-dir={prof}'.strip()
    began = time.time(); done = subprocess.run(['bash', '-c', command], cwd=cwd, capture_output=True, text=True, errors='replace', env=e)
    if done.returncode: print('failed', done.returncode, (done.stdout + done.stderr)[-1500:])
    return time.time() - began
def short(url):
    url = re.sub(r'^file://', '', url)
    url = re.sub(r'^.*/\.supercov/node_modules/', 'supercov:', url)
    url = re.sub(r'^.*/\.supercov/workspaces/workspace/[^/]+/', '', url)
    url = re.sub(r'^.*/project-\w+/', '', url)
    return re.sub(r'^.*node_modules/', 'nm:', url) or '(none)'
def read(path):
    p = json.load(open(path)); nodes = {n['id']: n for n in p['nodes']}
    own = collections.Counter(); ticks = p['samples']; deltas = p['timeDeltas']
    for s, d in zip(ticks, deltas): own[s] += d / 1000
    files, funcs, total = collections.Counter(), collections.Counter(), (p['endTime'] - p['startTime']) / 1000
    for i, ms in own.items():
        c = nodes[i]['callFrame']; f = short(c['url']); name = c['functionName'] or '(anonymous)'
        if not c['url']: f = name if name.startswith('(') else 'native'
        files[f] += ms; funcs[f"{name} {f}:{c['lineNumber'] + 1}"] += ms
    # the time below each function of Supercov's: what it was called for
    parent = {c: n['id'] for n in p['nodes'] for c in n.get('children', [])}
    under = collections.Counter()
    for i, ms in own.items():
        seen = set(); at = i
        while at is not None:
            c = nodes[at]['callFrame']; f = short(c['url'])
            key = f"{c['functionName'] or '(anonymous)'} {f}:{c['lineNumber'] + 1}"
            if key not in seen: seen.add(key); under[key] += ms
            at = parent.get(at)
    return total, files, funcs, under
for said in sys.argv[3:]:
    name, cwd, command = said.split('=', 2); cwd = os.path.abspath(cwd)
    took = [run(cwd, command) for _ in range(max(rounds, 3))]
    all_ = []
    for r in range(rounds):
        prof = os.path.join(out, f'{name}-{r}'); shutil.rmtree(prof, ignore_errors=True)
        run(cwd, command, prof)
        all_.append(sorted((read(p) for p in glob.glob(prof + '/*.cpuprofile')), key=lambda x: -x[0]))
    print(f'\n===== {name}: {statistics.median(took) * 1000:.0f} ms; processes under the profiler (ms):', [round(x[0]) for x in all_[-1]][:12])
    for title, at, most in (('self time by file', 1, 45), ('self time by function', 2, 60), ('time with what it calls', 3, 120)):
        print(f'-- {title}, longest process')
        keys = collections.Counter()
        for a in all_:
            for k, v in a[0][at].items(): keys[k] += v / len(all_)
        for k, v in keys.most_common(most): print(f'{v:9.1f}  {k[:170]}')
