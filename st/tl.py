# tl.py <supercov> <rounds> <file>: when each process of a run after an edit starts and ends, medians
import re,subprocess,sys,time,statistics as st,collections,glob,os
B,n,f=sys.argv[1],int(sys.argv[2]),sys.argv[3]; t=open(f).read(); R={}
def events(cmd):
    log='/tmp/strace.log'
    if os.path.exists(log): os.remove(log)
    subprocess.run(['strace','-f','--seccomp-bpf','-ttt','-s','300','-o',log,'-e','trace=execve,exit_group,fork,vfork,clone,clone3']+cmd,capture_output=True)
    name={}; out=[]; first=None; last=0
    for l in open(log,errors='replace'):
        m=re.match(r'(\d+)\s+([\d.]+) (.*)',l)
        if not m: continue
        pid,ts,rest=m.group(1),float(m.group(2)),m.group(3); first=first or ts; last=ts
        e=re.match(r'execve\("([^"]+)", \[(.*)\]',rest)
        if e and ('= 0' in rest or 'unfinished' in rest):
            a=re.findall(r'"([^"]*)"',e.group(2)); b=os.path.basename(e.group(1))
            if b in('compile','link','vet','asm','cover') : b+=' '+('-V' if '-V=full' in a else next((a[i+1] for i,x in enumerate(a) if x=='-p'),''))
            name[pid]=b; out.append(('start '+b,ts))
        if rest.startswith('+++ exited') and pid in name: out.append(('end '+name.pop(pid),ts))
    return first,last,out
try:
    for i in range(n+1):
        for who,cmd in (('plain',['go','test','./...']),('native',['go','test','-cover','./...']),('supercov',[B,'--','go','test','./...'])):
            open(f,'w').write(t+f"\nfunc edited{int(time.time()*1e6)}(a int) int {{ if a > {i} {{ return 1 }}; return {i} }}\n")
            a,z,ev=events(cmd)
            if i==0: continue
            r=R.setdefault(who,collections.defaultdict(list)); seen=collections.Counter()
            for x,ts in ev: seen[x]+=1; r[f"{x} #{seen[x]}"].append((ts-a)*1000)
            r['ALL OVER'].append((z-a)*1000)
finally: open(f,'w').write(t)
for who,r in R.items():
    print('==',who)
    for k,v in sorted(r.items(),key=lambda kv:st.median(kv[1])):
        if len(v)*2>n: print(f"{st.median(v):8.1f} {k}")
