"""outside.py <project dir> <edited file> <supercov> <out dir>: where Supercov's own time goes around `go test`.

Samples of Supercov's own process only (perf), warm and after an edit, and the system calls of one run of each."""
import collections, os, re, subprocess, sys, time
root, edited, supercov, out = sys.argv[1], sys.argv[2], sys.argv[3], os.path.abspath(sys.argv[4])
os.makedirs(out, exist_ok=True)
test = [supercov, 'go', 'test', '-count=1', './...']
path = os.path.join(root, edited); text = open(path).read(); stamp = int(time.time()) % 1000000
n = 0
def edit():
    global n; n += 1
    open(path, 'w').write(text + f'\nfunc supercovEdited() int {{ return {stamp * 1000 + n} }}\n')
def run(before=()):
    began = time.time()
    done = subprocess.run([*before, *test], cwd=root, capture_output=True, text=True, env={**os.environ, 'SUPERCOV_PHASE_TIMING': '1'})
    return time.time() - began, done
for _ in range(3): run()
for kind in ('warm', 'edited'):
    lines = []
    for _ in range(12):
        if kind == 'edited': edit()
        lines += [l for l in run()[1].stderr.splitlines() if 'timings' in l]
    names = re.findall(r'(\w+)=', lines[0])
    print(kind, 'median ms:', '  '.join(f"{name} {sorted(float(re.search(name + r'=([0-9.]+)ms', l).group(1)) for l in lines)[len(lines) // 2]:.1f}" for name in names))
def samples(kind, rounds):
    own, inclusive, total = collections.Counter(), collections.Counter(), 0
    for i in range(rounds):
        if kind == 'edited': edit()
        data = os.path.join(out, 'perf.data')
        run(('perf', 'record', '-q', '-F', '12000', '-g', '-o', data, '--'))
        said = subprocess.run(['perf', 'script', '-i', data, '-F', 'comm,pid,tid,time,ip,sym'], capture_output=True, text=True, errors='replace').stdout
        first = None
        for block in said.split('\n\n'):
            head, *frames = block.strip('\n').split('\n')
            m = re.match(r'\s*(.*?)\s+(\d+)/(\d+)\s', head)
            if not m: continue
            if first is None and m.group(1) == 'supercov': first = m.group(2)
            if m.group(2) != first: continue
            stack = [re.sub(r'\+0x[0-9a-f]+$', '', f.strip().split(' ', 1)[1]) if ' ' in f.strip() else '?' for f in frames]
            stack = [re.sub(r'::h[0-9a-f]{16}$', '', s) for s in stack]
            if not stack: continue
            total += 1; own[stack[0]] += 1
            for s in set(stack): inclusive[s] += 1
        os.remove(data)
    print(f'\n== {kind}: {total / rounds / 12:.1f} ms of processor time in Supercov itself, a run')
    print('-- by function, with what it calls (ms a run)')
    for s, c in inclusive.most_common(130): print(f'{c / rounds / 12:7.2f}  {s[:150]}')
    print('-- by function alone')
    for s, c in own.most_common(45): print(f'{c / rounds / 12:7.2f}  {s[:150]}')
for kind in ('warm', 'edited'): samples(kind, 30)
for kind in ('warm', 'edited'):
    if kind == 'edited': edit()
    run(('strace', '-f', '-b', 'execve', '-ttt', '-T', '-y', '-s', '80', '-o', os.path.join(out, f'strace-{kind}.txt')))
