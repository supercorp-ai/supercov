import json,subprocess,sys,time,statistics as st,collections
from datetime import datetime
B=sys.argv[1]; n=int(sys.argv[2]); f=sys.argv[3] if len(sys.argv)>3 else 'command.go'; t=open(f).read(); R={}
import re
def ts(x):
    if not x or x.startswith('0001'): return None
    m=re.match(r'(.*?:\d\d:\d\d)(\.\d+)?',x); return datetime.fromisoformat(m.group(1)).timestamp()+float(m.group(2) or 0)
try:
    for i in range(n+1):
        for who,pre in (('plain',[]),('native',[]),('supercov',[B,'--'])):
            open(f,'w').write(t+f"\nfunc edited{int(time.time()*1e6)}(a int) int {{ if a > {i} {{ return 1 }}; return {i} }}\n")
            g=f'/tmp/act-{who}.json'
            a=time.time(); subprocess.run(pre+['go','test',f'-debug-actiongraph={g}']+(['-cover'] if who=='native' else [])+['./...'],capture_output=True); w=(time.time()-a)*1000
            if i==0: continue
            r=R.setdefault(who,collections.defaultdict(list)); r['WALL'].append(w)
            A=json.load(open(g)); s=[ts(x.get('TimeStart')) for x in A if ts(x.get('TimeStart'))]; e=[ts(x.get('TimeDone')) for x in A if ts(x.get('TimeDone'))]; z=min(s); r['SPAN'].append((max(e)-z)*1000)
            for x in A:
                if ts(x.get('TimeStart')) and ts(x.get('TimeDone')):
                    d=(ts(x['TimeDone'])-ts(x['TimeStart']))*1000
                    if d>8: r[f"{x['Mode']} {x['Package']}"].append((d,(ts(x['TimeStart'])-z)*1000))
finally: open(f,'w').write(t)
for who,r in R.items():
    print('==',who)
    for k,v in sorted(r.items(),key=lambda kv:-(st.median(x[0] if isinstance(x,tuple) else x for x in kv[1])))[:16]:
        if isinstance(v[0],tuple): print(f"{st.median(x[0] for x in v):8.0f} ms from {st.median(x[1] for x in v):6.0f}  {k} (n={len(v)})")
        else: print(f"{st.median(v):8.0f} ms {k}")
