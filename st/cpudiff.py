# cpudiff.py <dir>: median self ms of each function in the test process (the last to start), by variant
import json,sys,glob,collections,statistics as st
def name(c):
    u=c['url']; b=u.split('/node_modules/')[-1] if '/node_modules/' in u else '/'.join(u.split('/')[-2:]); return (c['functionName'] or '<top>')+' '+b[-60:]
R=collections.defaultdict(list); W=collections.defaultdict(list)
for d in sorted(glob.glob(sys.argv[1]+'/*/')):
    v=d.rstrip('/').split('/')[-1].split('-')[0]; ps=[json.load(open(p)) for p in glob.glob(d+'*.cpuprofile')]; ps.sort(key=lambda p:p['startTime'])
    first,P=ps[0],ps[-1]; N={n['id']:n for n in P['nodes']}; F=collections.Counter(); G=collections.Counter()
    for i,dt in zip(P['samples'],P['timeDeltas']):
        c=N[i]['callFrame']; F[name(c)]+=dt/1000
    R[v].append(F); W[v].append(((P['startTime']-first['startTime'])/1000,(P['endTime']-P['startTime'])/1000,(first['endTime']-P['endTime'])/1000,(first['endTime']-first['startTime'])/1000,len(ps)))
for v in W: print(v,'before test process, test process, after it, first process, processes:',[round(st.median(x),1) for x in zip(*W[v])])
def med(v,k): return st.median([f.get(k,0) for f in R[v]])
for v in [x for x in R if x!='plain']:
    K={k for w in(v,'plain') for f in R[w] for k in f}; D=sorted(((med(v,k)-med('plain',k),k) for k in K),reverse=True)
    print('==',v,'more than plain, sum',round(sum(d for d,_ in D),1))
    for d,k in D[:45]: print('  %+.2f (%.2f) %s'%(d,med(v,k),k))
    print('   less:'); 
    for d,k in D[-8:]: print('  %+.2f %s'%(d,k))
