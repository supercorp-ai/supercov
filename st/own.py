"""own.py <project dir> <edited file or -> <supercov> <log whose first line is the measured command> <out dir>

Where Supercov's own process spends its time around a test command: its phases, then samples of that process alone,
of its main thread (what the run waits for) and of all its threads, warm and after an edit."""
import collections, os, re, statistics, subprocess, sys, time
root, edited, supercov, log, out = sys.argv[1], sys.argv[2], os.path.abspath(sys.argv[3]), sys.argv[4], os.path.abspath(sys.argv[5])
os.makedirs(out, exist_ok=True)
command = open(log).readline()[2:].strip()
command = re.sub(r'^\S*/supercov\s+', supercov + ' ', command)
print('command', command)
path = os.path.join(root, edited) if edited != '-' else None
text = open(path).read() if path else ''
mark = {'.go': '\nfunc supercovEdited() int { return %d }\n', '.rb': '\ndef supercov_edited_%d; end\n', '.py': '\ndef supercov_edited():\n    return %d\n',
        '.rs': '\n#[allow(dead_code)]\nfn supercov_edited() -> u64 { %d }\n', '.js': '\nfunction supercovEdited() { return %d; }\n', '.mjs': '\nfunction supercovEdited() { return %d; }\n',
        '.ts': '\nexport function supercovEdited() { return %d; }\n', '.java': '\nclass SupercovEdited%d {}\n'}
stamp = (int(time.time()) % 1000000) * 1000
n = 0
RATE = 10000
def edit():
    global n; n += 1
    with open(path, 'w') as f: f.write(text + mark[os.path.splitext(edited)[1]] % (stamp + n))
def run(prefix=''):
    began = time.time()
    done = subprocess.run(['bash', '-c', f'exec {prefix} {command}' if prefix else command], cwd=root, capture_output=True, text=True, errors='replace', env={**os.environ, 'CI': 'true', 'SUPERCOV_PHASE_TIMING': '1'})
    return time.time() - began, done
kinds = ['warm'] + (['edited'] if path else [])
for kind in kinds:
    lines, took = [], []
    for _ in range(10):
        if kind == 'edited': edit()
        t, done = run(); took.append(t)
        lines += [l for l in done.stderr.splitlines() if 'timings initialization' in l]
    names = re.findall(r'(\w+)=', lines[0])
    print(f'{kind}: {statistics.median(took) * 1000:.0f} ms; phases, median ms:', '  '.join(f"{name} {statistics.median(float(re.search(name + r'=([0-9.]+)ms', l).group(1)) for l in lines):.1f}" for name in names))
    rounds = 12
    alone, among, main_own, main_all, total, main_total = [collections.Counter() for _ in range(4)] + [0, 0]
    for _ in range(rounds):
        if kind == 'edited': edit()
        data = os.path.join(out, 'perf.data')
        run(f'perf record -q -F {RATE} -g -o {data} --')
        if not os.path.exists(data): print('no samples'); sys.exit(1)
        said = subprocess.run(['perf', 'script', '--no-inline', '-i', data, '--comm', 'supercov', '-F', 'comm,pid,tid,time,ip,sym'], capture_output=True, text=True, errors='replace').stdout
        os.remove(data)
        first = None
        for block in said.split('\n\n'):
            head, *frames = block.strip('\n').split('\n')
            m = re.match(r'\s*(.*?)\s+(\d+)/(\d+)\s', head)
            if not m: continue
            if first is None and m.group(1).startswith('supercov'): first = m.group(2)
            if m.group(2) != first: continue
            stack = [re.sub(r'\+0x[0-9a-f]+$', '', f.strip().split(' ', 1)[1]) if ' ' in f.strip() else '?' for f in frames]
            stack = [re.sub(r'::h[0-9a-f]{16}$', '', s) for s in stack]
            if not stack: continue
            total += 1; alone[stack[0]] += 1
            for s in set(stack): among[s] += 1
            if m.group(2) == m.group(3):
                main_total += 1; main_own[stack[0]] += 1
                for s in set(stack): main_all[s] += 1
    ms = lambda c: c / rounds / RATE * 1000
    print(f'\n== {kind}: {ms(total):.1f} ms of processor time in Supercov itself a run, {ms(main_total):.1f} of them in its main thread')
    for title, table, most in (('main thread, with what it calls', main_all, 90), ('main thread, by function alone', main_own, 25), ('all threads, with what it calls', among, 110), ('all threads, by function alone', alone, 40)):
        print(f'-- {title} (ms a run)')
        for s, c in table.most_common(most): print(f'{ms(c):7.2f}  {s[:150]}')
if path:
    with open(path, 'w') as f: f.write(text)
