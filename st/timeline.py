# timeline.py <supercov> <project dir> <runs> <out dir>: what each thread of `supercov -- node --test` does before the tests
# start and after they end, by perf's samples and its record of each thread's switches.
import collections, os, re, statistics as st, subprocess, sys
binary, project, runs, out = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4]
command = os.environ.get('TIMED', 'node --test').split()
os.makedirs(out, exist_ok=True)
env = {**os.environ, 'SUPERCOV_PHASE_TIMING': '1'}
quiet = dict(cwd=project, env=env, stdout=subprocess.DEVNULL)
for _ in range(4): subprocess.run([binary, '--', *command], **quiet, stderr=subprocess.DEVNULL)
OURS = re.compile(r'supercov(?:_engine|_contracts)?::|^main$|<supercov')
# The outermost functions say little; the innermost of the engine's own are too many: the third to sixth, by name.
SKIP = re.compile(r'(?:threads::(?:spawn|spawn_named|both|background|run_workers|parallel|spawn_scoped|work)|\{\{closure\}\}$|fault::|__rust|core::ops|std::)')
def short(name):
    name = re.sub(r'\+0x[0-9a-f]+$', '', name)
    return re.sub(r'::h[0-9a-f]{16}$', '', name)
def said(name): return re.sub(r'supercov_engine::|supercov_contracts::', '', name)
def heads(path):
    text = subprocess.run(['perf', 'script', '--no-inline', '-i', path, '-F', 'comm,pid,tid,time,event', '-G'], capture_output=True, text=True, errors='replace').stdout
    for line in text.split('\n'):
        m = re.match(r'\s*(.+?)\s+(\d+)/(\d+)\s+(\d+\.\d+):\s*(.*)$', line)
        if m: yield m[1], int(m[2]), int(m[3]), float(m[4]) * 1e3, m[5]
def events(path, pid):
    text = subprocess.run(['perf', 'script', '--no-inline', '-i', path, '--pid', str(pid), '-F', 'comm,pid,tid,time,event,ip,sym,trace'], capture_output=True, text=True, errors='replace').stdout
    for block in text.split('\n\n'):
        lines = block.split('\n')
        while lines and not lines[0].strip(): lines.pop(0)
        if not lines: continue
        head = lines[0]
        m = re.match(r'\s*(.+?)\s+(\d+)/(\d+)\s+(\d+\.\d+):\s*(.*)$', head)
        if not m: continue
        yield m[1], int(m[2]), int(m[3]), float(m[4]) * 1e3, m[5], [short(re.sub(r'^\s*[0-9a-f]+\s+', '', l)) for l in lines[1:] if l.strip()], lines
whole = []; tables = {'before': collections.Counter(), 'after': collections.Counter()}; waits = {'before': collections.Counter(), 'after': collections.Counter()}; lengths = {'before': [], 'after': []}
for n in range(runs):
    data = f'{out}/perf.data'
    r = subprocess.run(['sudo', 'perf', 'record', '-q', '-F', '9973', '-e', 'cpu-clock', '-e', 'sched:sched_switch', '--call-graph', 'fp', '-o', data, '--', 'sudo', '-E', '-u', os.environ['USER'], 'env', f"PATH={os.environ['PATH']}", binary, '--', *command], **quiet, stderr=subprocess.PIPE, text=True)
    timing = re.findall(r'\[supercov\] timings ([^\n]*)', r.stderr); print(f'run {n}', r.returncode, timing[-1] if timing else r.stderr[-300:], flush=True)
    subprocess.run(['sudo', 'chmod', '644', data])
    seen = list(heads(data))
    pid = next((p for comm, p, *_ in seen if comm.startswith('supercov')), None)
    if pid is None: print('no supercov process'); continue
    own = list(events(data, pid)); os.system(f'sudo rm -f {data}')
    first, last = own[0][3], own[-1][3]
    # The command: the first and last moment of any other process below it that is not git.
    others = [e for e in seen if e[1] != pid and first < e[3] < last and re.match(r'node|npm|sh|MainThread', e[0])]
    begin, end = others[0][3], others[-1][3]
    lengths['before'].append(begin - first); lengths['after'].append(last - end)
    whole.append((n, own, first, begin, end, last))
    for comm, p, tid, at, what, stack, _ in own:
        phase = 'before' if at < begin else 'after' if at > end else None
        if phase is None or not stack: continue
        ours = [f for f in stack if OURS.search(f) and not SKIP.search(f)]
        if 'cpu-clock' in what or not what.startswith('sched'):
            for f in dict.fromkeys(ours): tables[phase][('main' if tid == pid else 'other', f)] += 1
            tables[phase][('main' if tid == pid else 'other', '(all)')] += 1
print('milliseconds before the command and after it:', *(f"{k} {st.median(v):.1f} ({', '.join(f'{x:.0f}' for x in v)})" for k, v in lengths.items()))
per = 1000 / 9973 / max(1, len(whole))
for phase, table in tables.items():
    print(f'\n== {phase}: processor time by function of ours, inclusive, ms a run (main thread / others)')
    names = collections.Counter()
    for (_, f), c in table.items(): names[f] += c
    for f, c in names.most_common(110): print(f"{table[('main', f)] * per:8.2f} {table[('other', f)] * per:8.2f}  {said(f)[:150]}")
# The main thread's own timeline in the run nearest the median: what it runs or waits in, in pieces.
def pieces(own, tid, a, b):
    row = [(at, 'wait' if what.startswith('sched') else 'run', stack) for _, _, t, at, what, stack, _ in own if t == tid and a <= at <= b and stack]
    result = []
    for i, (at, state, stack) in enumerate(row):
        ours = [f for f in stack if OURS.search(f) and not SKIP.search(f)]
        name = ' < '.join(said(f)[-60:] for f in ours[:3]) or '(' + ' < '.join(stack[:3])[:100] + ')'
        until = row[i + 1][0] if i + 1 < len(row) else b
        if result and result[-1][2] == name and result[-1][3] == state: result[-1][1] = until
        else: result.append([at, until, name, state])
    return result
if whole:
    for phase in ('before', 'after'):
        middle = sorted(whole, key=lambda w: (w[3] - w[2]) if phase == 'before' else (w[5] - w[4]))[len(whole) // 2]
        n, own, first, begin, end, last = middle; a, b = (first, begin) if phase == 'before' else (end, last)
        busy = collections.Counter(t for _, _, t, at, what, stack, _ in own if a <= at <= b)
        print(f'\n== {phase}, run {n}: {b - a:.1f} ms; threads with samples: {len(busy)}')
        for tid, _ in ([(own[0][1], 0)] + [x for x in busy.most_common(9) if x[0] != own[0][1]]):
            print(f'-- thread {"main" if tid == own[0][1] else tid}')
            for s, e, name, state in pieces(own, tid, a, b):
                if e - s >= 0.35: print(f'  {s - a:7.2f} {e - s:6.2f} {state:4} {name[:190]}')
