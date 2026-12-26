"""wrapcost.py <project dir> <edited file> <rounds> <name=binary[;VARIABLE=value]>...

Where the processor time of one `go test` after an edit that shifts lines goes, by program; of the wrapper's own processes
by function; and how long each call of the wrapper keeps Go waiting before and after the tool itself."""
import collections, os, re, shutil, statistics, subprocess, sys, time
root, edited, rounds = os.path.abspath(sys.argv[1]), sys.argv[2], int(sys.argv[3])
test = ['go', 'test', '-count=1', './...']
text = open(os.path.join(root, edited)).read()
stamp = int(time.time()) % 1000000
n = 0
RATE = 8000
for a in sys.argv[4:]:
    name, said = a.split('=', 1); path, *more = said.split(';')
    own = dict(m.split('=', 1) for m in more)
    place = f'{root}-{name}'
    shutil.copytree(root, place, symlinks=True)
    def edit():
        global n; n += 1
        open(os.path.join(place, edited), 'w').write(f'// edited {n}\n' * (n % 7 + 1) + '\n' + text + f'\nfunc supercovEdited() int {{ return {stamp * 1000 + n} }}\n')
    def run(before=()):
        return subprocess.run([*before, path, *test], cwd=place, capture_output=True, text=True, env={**os.environ, **own})
    for _ in range(2): run()
    for _ in range(3): edit(); run()
    by_program, own_time, inclusive, count = collections.Counter(), collections.Counter(), collections.Counter(), collections.Counter()
    ahead_of, behind, whole = [], [], []
    for _ in range(rounds):
        edit()
        data = f'{place}.perf'
        run(('perf', 'record', '-q', '-F', str(RATE), '-g', '-o', data, '--'))
        said = subprocess.run(['perf', 'script', '-i', data, '--show-task-events', '-F', 'comm,pid,tid,time,event,ip,sym'], capture_output=True, text=True, errors='replace').stdout
        os.remove(data)
        program, first, parent, started, ended = {}, None, {}, {}, {}
        for block in said.split('\n\n'):
            for line in block.split('\n'):
                m = re.match(r'\s*(.*?)\s+(\d+)/(\d+)\s+([0-9.]+):\s+(PERF_RECORD_(\w+))(.*)', line)
                if not m: continue
                pid, at, kind, rest = m.group(2), float(m.group(4)) * 1000, m.group(6), m.group(7)
                if kind == 'COMM' and 'exec' in rest:
                    who = re.search(r'exec: (\S+?):', rest)
                    who = who.group(1) if who else '?'
                    program[pid] = who; started.setdefault(pid, []).append((at, who)); count[who] += 1
                    if first is None and who == 'supercov' or first is None and who == os.path.basename(path)[:15]: first = pid
                elif kind == 'FORK':
                    m = re.search(r'\((\d+):(\d+)\):\((\d+):(\d+)\)', rest)
                    if m and m.group(1) != m.group(3): parent[m.group(1)] = m.group(3)
                elif kind == 'EXIT':
                    m = re.search(r'\((\d+):(\d+)\)', rest)
                    if m and m.group(1) == m.group(2): ended[m.group(1)] = at
        base = os.path.basename(path)[:15]
        for block in said.split('\n\n'):
            lines = [l for l in block.split('\n') if l.strip() and 'PERF_RECORD' not in l]
            if not lines: continue
            m = re.match(r'\s*(.*?)\s+(\d+)/(\d+)\s+([0-9.]+):', lines[0])
            if not m: continue
            pid, at = m.group(2), float(m.group(4)) * 1000
            who = m.group(1)
            for began, w in started.get(pid, []):
                if began <= at: who = w
            if who == base: who = 'supercov itself' if pid == first else 'wrapper'
            by_program[who] += 1
            if who != 'wrapper': continue
            stack = [re.sub(r'\+0x[0-9a-f]+$', '', f.strip().split(' ', 1)[1]) if ' ' in f.strip() else '?' for f in lines[1:]]
            stack = [re.sub(r'::h[0-9a-f]{16}$', '', s) for s in stack]
            if not stack: continue
            own_time[stack[0]] += 1
            for s in set(stack): inclusive[s] += 1
        for pid, starts in started.items():
            if pid == first or starts[-1][1] != base: continue
            children = [c for c, p in parent.items() if p == pid and c in started and c in ended]
            if pid not in ended: continue
            if children:
                c = children[0]
                ahead_of.append(started[c][0][0] - starts[-1][0]); behind.append(ended[pid] - ended[c])
            else: whole.append(ended[pid] - starts[-1][0])
    print(f'\n===== {name}: processor time by program, ms a run (samples / {RATE / 1000:.0f})')
    print('   '.join(f'{w} {c / rounds / RATE * 1000:.0f} ({count.get(w, 0) / rounds:.0f}x)' for w, c in by_program.most_common(16)), '  all', round(sum(by_program.values()) / rounds / RATE * 1000))
    print('processes started a run:', {w: round(c / rounds, 1) for w, c in count.most_common(20)})
    if ahead_of:
        q = lambda v: f'{len(v) / rounds:.1f} a run, median {statistics.median(v):.2f}, mean {statistics.mean(v):.2f}, 90 % under {sorted(v)[int(len(v) * .9)]:.2f}'
        print('wrapper, start to the tool\'s start (ms):', q(ahead_of)); print('wrapper, the tool\'s end to its own (ms):', q(behind))
        if whole: print('wrapper that started no tool, start to end (ms):', q(whole))
    if inclusive:
        print('-- the wrapper by function, with what it calls (ms a run)')
        for s, c in inclusive.most_common(70): print(f'{c / rounds / RATE * 1000:8.2f}  {s[:140]}')
        print('-- by function alone')
        for s, c in own_time.most_common(40): print(f'{c / rounds / RATE * 1000:8.2f}  {s[:140]}')
