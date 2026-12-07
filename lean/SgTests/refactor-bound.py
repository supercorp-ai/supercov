"""The upper bound: the share of selected test-seconds that old ≡ new proofs could skip.

  python3 refactor-bound.py <supergateway clone> <changed.jsonl> <calls-all.jsonl> <refactors.jsonl>

Per commit, the tests that reach a change (selection); a test is skippable when every change it
reaches is a refactor (classify-refactors.py); removed functions and modules count as behaviour.
"""
import json,collections,sys,os,importlib.util
W=os.path.dirname(os.path.abspath(__file__))+'/'
repo,changed_f,calls_f,verd_f=sys.argv[1:5]
sys.argv=[sys.argv[0],repo,'x','y']
spec=importlib.util.spec_from_file_location('rt',W+'refactor-tasks.py'); rt=importlib.util.module_from_spec(spec); spec.loader.exec_module(rt)
tasks=[json.loads(l) for l in open(W+'data/refactor-tasks.jsonl')]
verd={json.loads(l)['id']:json.loads(l) for l in open(verd_f)}
ids={}
rs=[json.loads(l) for l in open(changed_f)]
for r in rs:
    for c in r['changes']:
        if c['tests']:
            k,_=rt.key(r,c)
            if k is not None and k not in ids: ids[k]=f'c{len(ids):03d}'
tests={}
for l in open(calls_f):
    if l.startswith('{"tested"'):
        r=json.loads(l); tests[(r['tested'],r['test'])]=(r.get('ms') or 0)/1000
tot_sel=tot_skip=0; per=[]; nrefac_s=collections.Counter()
for r in rs:
    reached=collections.defaultdict(list)
    for c in r['changes']:
        if not c['tests']: continue
        k,_=rt.key(r,c)
        v=verd.get(ids[k],{}).get('verdict') if k else 'behaviour'
        for t in c['tests']: reached[tuple(t)].append(v)
    sel=sum(tests.get(t,0) for t in reached)
    skip=sum(tests.get(t,0) for t,vs in reached.items() if all(x=='refactor' for x in vs))
    tot_sel+=sel; tot_skip+=skip; per.append((r['commit'][:8],round(sel,1),round(skip,1),len(reached),sum(1 for vs in reached.values() if all(x=='refactor' for x in vs))))
print(f"selected test-seconds over {len(rs)} commits: {tot_sel:.1f}; skippable if every refactor were proved: {tot_skip:.1f} ({100*tot_skip/max(tot_sel,1e-9):.1f}%)")
full=sum(tests.values())*len(rs); print(f"full runs: {full:.0f} s; selection runs {100*tot_sel/full:.1f}% of that; refactor proofs would cut it to {100*(tot_sel-tot_skip)/full:.1f}%")
print('commits with a skippable test:',sum(1 for p in per if p[2]>0))
for p in sorted(per,key=lambda p:-p[2])[:10]: print(p)
