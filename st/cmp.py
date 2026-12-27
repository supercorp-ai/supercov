import json,re
bad=0
import sys
S=sys.argv[1]+'/'
def load(i):
    text=open(S+f'ans-{i}.json').read(); a=json.loads(text); names={}
    def walk(v):
        if isinstance(v,dict):
            if re.match('[a-z]+-phase:',str(v.get('id',''))) and 'kind' in v and 'source' in v: names[v['id']]=f"{v['source']} {v['kind']}"
            for x in v.values(): walk(x)
        elif isinstance(v,list):
            for x in v: walk(x)
    walk(a)
    left=set(re.findall(r'[a-z]+-phase:[0-9a-f]+',text))-set(names)
    def norm(v):
        if isinstance(v,dict): return {names.get(k,k):norm(x) for k,x in v.items()}
        if isinstance(v,list): return sorted((norm(x) for x in v),key=lambda x:json.dumps(x,sort_keys=True))
        return names.get(v,re.sub(r'([a-z]+-(?:phase|attempt)):[0-9a-f]{24}',r'\1:ID',v)) if isinstance(v,str) else v
    return {k:norm(v) for k,v in a.items()},len(names),len(left)
L=[load(i) for i in (1,2,3,4)]; a=[x[0] for x in L]; print('phases named',[x[1] for x in L],'unnamed',[x[2] for x in L])
print({k:(len(v) if hasattr(v,'__len__') else v) for k,v in a[0].items()})
for x,y,t in ((0,2,'old/old'),(1,3,'new/new'),(0,1,'old/new'),(2,3,'old/new')):
    d=[k for k in sorted(set(a[x])|set(a[y])) if a[x].get(k)!=a[y].get(k)]
    print(t,'different:',d or 'none')
    bad+=bool(d) and t=='old/new'
    if t!='old/old':
        for k in d[:3]:
            p,q=json.dumps(a[x].get(k),sort_keys=True),json.dumps(a[y].get(k),sort_keys=True); i=next((i for i,(c,e) in enumerate(zip(p,q)) if c!=e),min(len(p),len(q))); print('  ',k,i,p[max(0,i-200):i+200],'\n      ',q[max(0,i-200):i+200])

steady=[k for k in a[0] if a[0].get(k)==a[2].get(k) and a[1].get(k)==a[3].get(k)]; wrong=[k for k in steady if a[0][k]!=a[1].get(k)]; print('steady',steady,'wrong',wrong); bad=len(wrong)
print('BAD',bad); sys.exit(bool(bad))
