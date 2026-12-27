# ab.py <rounds> <old> <new> <command...>: instructions and wall of whole runs, each binary with its own kept store (a warm run first)
import subprocess,sys,re,statistics as st,time,shutil,os
n=int(sys.argv[1]); bins=sys.argv[2:4]; cmd=sys.argv[4:]; r={b:[] for b in bins+['plain']}
def run(b):
    c=(['/usr/bin/time','-l']+([] if b=='plain' else [b,'--'])+cmd); t=time.time(); p=subprocess.run(c,capture_output=True,text=True); w=time.time()-t
    m=re.search(r'(\d+)\s+instructions retired',p.stderr); 
    return int(m.group(1))/1e6, w*1000, sum(map(int,re.findall(r'tests=(\d+)',p.stderr+p.stdout)))
for b in bins:
    run(b)
    for _ in range(n): r[b].append(run(b))
for _ in range(n): r['plain'].append(run('plain'))
for b in r: print(b.split('/')[-1],[round(st.median(x),1) for x in zip(*r[b])],[round(min(x),1) for x in zip(*r[b])])
