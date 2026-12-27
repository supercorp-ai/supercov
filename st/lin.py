# lin.py <rounds> <old binary> <old dir> <new binary> <new dir> <command>: paired walls and CPU of whole runs, in turn
import subprocess, sys, time, os, statistics as st
n = int(sys.argv[1]); sides = {'old': sys.argv[2:4], 'new': sys.argv[4:6]}; cmd = sys.argv[6]
r = {s: [] for s in ('plain', *sides)}
def run(s):
    pre, cwd = ('', sides['old'][1]) if s == 'plain' else (sides[s][0] + ' -- ', sides[s][1])
    store = os.path.join(cwd, '.supercov')
    if s != 'plain' and os.path.isdir(store + '-' + s): os.rename(store + '-' + s, store)
    a = os.times(); t = time.time()
    p = subprocess.run(pre + cmd, shell=True, cwd=cwd, capture_output=True); w = time.time() - t; b = os.times()
    if s != 'plain': os.rename(store, store + '-' + s)
    if p.returncode: print(s, 'EXIT', p.returncode, p.stdout[-1500:].decode(), p.stderr[-1500:].decode())
    return w * 1000, (b.children_user - a.children_user) * 1000, (b.children_system - a.children_system) * 1000
for s in r: run(s)
for i in range(n):
    for s in (list(r) if i % 2 else list(r)[::-1]): r[s].append(run(s))
for s in r: print(s, 'wall, user, system ms', [round(st.median(x), 1) for x in zip(*r[s])], 'least', [round(min(x), 1) for x in zip(*r[s])])
d = [a[0] - b[0] for a, b in zip(r['new'], r['old'])]; print('new - old wall', round(st.median(d), 1), 'faster in', sum(x < 0 for x in d), 'of', n)
