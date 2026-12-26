"""hang.py <binary> <test> <runs> <at once> <limit s>: the test again and again; where one runs into the limit, what its processes do"""
import os, signal, subprocess, sys, threading, time, queue
binary, test = os.path.abspath(sys.argv[1]), sys.argv[2]
runs, at_once, limit = map(int, sys.argv[3:6])
here = os.path.dirname(os.path.abspath(__file__)); say = threading.Lock(); work = queue.Queue(); took = []; hung = []
for n in range(runs): work.put(n)
def table():
    rows = {}
    for line in subprocess.run(['ps', '-eo', 'pid=,ppid=,etimes=,time=,stat=,wchan:32=,args='], capture_output=True, text=True).stdout.splitlines():
        pid, ppid, rest = line.split(None, 2); rows[int(pid)] = (int(ppid), rest)
    return rows
def tree(root):
    rows = table(); found = []
    def walk(pid, depth):
        if pid not in rows: return
        found.append((pid, depth, rows[pid][1]))
        for child, (parent, _) in sorted(rows.items()):
            if parent == pid: walk(child, depth + 1)
    walk(root, 0); return found
def one(n):
    out = open(f'out-{n}.txt', 'w+')
    child = subprocess.Popen([binary, '--exact', test, '--nocapture', '--test-threads=1'], stdout=out, stderr=subprocess.STDOUT, start_new_session=True, cwd=os.environ['CRATE'])
    began = time.monotonic()
    try:
        code = child.wait(limit); took.append(time.monotonic() - began)
        with say: print(n, 'exit', code, round(took[-1], 1), flush=True)
        if code:
            out.seek(0)
            with say: print(out.read()[-3000:], flush=True)
        return
    except subprocess.TimeoutExpired: pass
    hung.append(n)
    with say:
        print(f'==== {n} HANGS after {limit} s', flush=True)
        found = tree(child.pid)
        for pid, depth, rest in found: print('  ' * depth, pid, rest[:260], flush=True)
        for pid, depth, rest in found:
            if '/node' in rest.split(None, 4)[-1][:60] or ' node ' in ' ' + rest + ' ' or rest.split(None, 4)[-1].startswith('node'):
                print('-- node', pid, flush=True)
                try: print(subprocess.run(['node', f'{here}/ask.mjs', str(pid)], capture_output=True, text=True, timeout=25).stdout[-5000:], flush=True)
                except subprocess.TimeoutExpired: print('no answer', flush=True)
            elif 'supercov' in rest or 'cli-' in rest:
                print('-- threads of', pid, flush=True)
                for t in sorted(os.listdir(f'/proc/{pid}/task')):
                    try: print('  ', t, open(f'/proc/{pid}/task/{t}/comm').read().strip(), open(f'/proc/{pid}/task/{t}/wchan').read().strip(), flush=True)
                    except OSError: pass
                print(subprocess.run(['sudo', 'gdb', '-p', str(pid), '-batch', '-ex', 'thread apply all bt 25'], capture_output=True, text=True, timeout=120).stdout[-9000:] if os.path.exists('/usr/bin/gdb') else 'no gdb', flush=True)
        out.seek(0); print('-- what it said'); print(out.read()[-2500:], flush=True)
        for pid, depth, rest in reversed(found):
            try: os.kill(pid, signal.SIGKILL)
            except OSError: pass
def worker():
    while not hung or len(hung) < 3:
        try: n = work.get_nowait()
        except queue.Empty: return
        one(n)
threads = [threading.Thread(target=worker) for _ in range(at_once)]
[t.start() for t in threads]; [t.join() for t in threads]
took.sort(); print(f'{len(took)} ended, median {took[len(took) // 2]:.1f} s, longest {took[-1]:.1f} s; {len(hung)} hung: {hung}')
