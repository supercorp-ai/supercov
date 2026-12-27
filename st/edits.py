# edits.py <rounds> <file> <binary...> -- <command...>: phases after an edit at the end of <file>, binaries by turns
import os,re,subprocess,sys,statistics as st,time
a=sys.argv; k=a.index('--'); n=int(a[1]); f=a[2]; bins=a[3:k]; cmd=a[k+1:]; t=open(f).read(); r={b:{} for b in bins}; E=os.environ.pop('EDIT')
one=os.environ.pop('PROFILE',None)
try:
    for i in range(n+1):
        for b in (bins if i%2 else bins[::-1]):
            open(f,'w').write(t+E.replace('\\n','\n').replace('@',str(int(time.time()*1000)%10**9))+'\n')
            c=([] if b=='plain' else [b,'--'])+cmd
            if one and i==n: c=['samply','record','-r','10000','-s','-o',one,'--unstable-presymbolicate']+c
            s=time.time(); p=subprocess.run(c,capture_output=True,text=True); w=(time.time()-s)*1000
            if p.returncode: print('EXIT',p.returncode,(p.stdout+p.stderr)[-600:])
            if i==0: continue
            r[b].setdefault('wall',[]).append(w)
            m=re.search(r'timings (.*)',p.stderr)
            for x,y in re.findall(r'(\w+)=([\d.]+)ms',m.group(1) if m else ''): r[b].setdefault(x,[]).append(float(y))
finally: open(f,'w').write(t)
for b in bins:
    q={x:round(st.median(y),1) for x,y in r[b].items()}; print(b.split('/')[-1],q,'outside',round(q['wall']-q.get('total',q['wall']),1))
