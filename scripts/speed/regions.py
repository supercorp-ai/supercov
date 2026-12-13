from pathlib import Path
import collections, gzip, json, sys

root=Path(sys.argv[1])
directory=root/'census'
def manifest():
    with gzip.open(root/'evidence-unit'/'evidence.raw.gz') as f:
        assert f.readline()==b'SUPERCOV-EVIDENCE-3\n'
        while (length:=f.read(4)):
            d=json.loads(f.read(int.from_bytes(length,'big')))
            body=f.read(d['bytes'])
            if d['path']=='manifest.json':return json.loads(body)
    raise RuntimeError('missing manifest')
def position(p):return p['line'],p['column']
def limit(p):
    lines=p['source'].split('\n')
    return p['line']+len(lines)-1,(1 if len(lines)>1 else p['column'])+len(lines[-1].encode('utf-16-le'))//2
def prepare(m):
    directory.mkdir(exist_ok=True)
    by_file=collections.defaultdict(list)
    ids={}
    for p in m['points']:
        ids[p['id']]=p
        if p['kind']=='function':
            by_file[p['file']].append((position(p),limit(p),p['id']))
    for b in m['branches']:
        for alt in b['alternatives']:ids[alt['id']]=b
    for d in m['decisions']:ids[d['id']]=d
    for spans in by_file.values():
        spans.sort(key=lambda t:(t[0],-t[1][0],-t[1][1]),reverse=True)
    for key,table in m['probeTables'].items():
        groups=[]
        places={}
        def locate(i):
            p=ids[i]
            name=p['file']
            own=i if p.get('kind')=='function' else None
            if own is None:
                pos=position(p)
                own=next((k for a,z,k in by_file[name] if a<=pos<z),None)
            if own not in places:
                places[own]=len(groups)
                label=ids[own] if own else {}
                groups.append(dict(name=name,line=label.get('line',0),label=label.get('label','module' if not own else '?'),p=[],d=[]))
            return places[own]
        hits=list(map(locate,table['points']))
        decisions=list(map(locate,table['decisions']))
        ignored={i for i,_ in table.get('follows',[])}
        distinct=set()
        for i,k in enumerate(table['points']):
            if i not in ignored and k not in distinct:
                groups[hits[i]]['p'].append(i)
                distinct.add(k)
        for i,k in enumerate(table['decisions']):
            if k not in distinct:
                # A width-n short-circuit tree has at least n+1 structural
                # paths. A mixed tree can have more. This is optimistic.
                width=len(ids[k]['conditions'])
                groups[decisions[i]]['d'].append([i,width+1])
                distinct.add(k)
        (directory/(key+'.json')).write_text(json.dumps(dict(groups=groups,hits=hits,decisions=decisions)))
    print('tables',len(m['probeTables']))
def report():
    counts=collections.defaultdict(lambda:[0]*7)
    for path in directory.glob('calls-*.jsonl'):
        with path.open() as f:
            for line in f:
                for key,i,*row in json.loads(line):
                    for j,n in enumerate(row):counts[(key,i)][j]+=n
    assert counts,'No probes reported'
    groups={}
    rows=[]
    totals=collections.defaultdict(collections.Counter)
    for (key,i),(h,m,d,v,n,p,q) in counts.items():
        if key not in groups:groups[key]=json.loads((directory/(key+'.json')).read_text())['groups']
        g=groups[key][i]
        repeat=h+d-m-v
        assert h>=m and d>=v and n>=p>=q and bool(n)==bool(repeat)
        values=dict(calls=h+d,repeat=repeat,points=h,decision=d,sampled=n,pointsFull=round(repeat*p/(n or 1)),full=round(repeat*q/(n or 1)))
        name=g['name']
        kind='module' if not g['line'] else 'function'
        for category in ('all',kind,'woff' if 'woff' in name.lower() else 'other', 'branching' if g['d'] else 'straight'):
            totals[category].update(values)
        rows.append(dict(**values,file=name,line=g['line'],label=g['label'],npoints=len(g['p']),ndecisions=len(g['d'])))
    rows.sort(key=lambda x:-x['calls'])
    (root/'census-summary.json').write_text(json.dumps(dict(totals=totals,rows=rows)))
    for k,v in totals.items():print(k,dict(v))
    for r in rows[:16]:print(r)
if sys.argv[2]=='prepare':prepare(manifest())
else:report()
