from collections import Counter
import json,re,sys
from pathlib import Path
by_file, by_function, callers, stacks = Counter(), Counter(), Counter(), Counter()
samples=[]
def frame(node):
    f=node['callFrame']
    source=f['url'].split('?')[0].split('#')[0]
    if source.startswith('data:'):source='data'
    source=re.sub(r'^file:///home/runner/work/_temp/fixture/','',source)
    source=re.sub(r'^.*?/node_modules/','node_modules/',source)
    function=f['functionName'][:110] or '<anonymous>'
    return source[:220], function+' '+source[:220]+':'+str(f['lineNumber']+1)
for p in Path(sys.argv[1]).glob('*.cpuprofile'):
    with p.open() as handle: raw=json.load(handle)
    frames={n['id']:frame(n) for n in raw['nodes']}
    parent={c:n['id'] for n in raw['nodes'] for c in n.get('children',[])}
    busy=0
    for node in raw['nodes']:
        n=node.get('hitCount',0)
        if not n:continue
        f=node['id']
        source,name=frames[f]
        if name.startswith(('(idle)','(root)')):continue
        busy+=n
        by_file[source]+=n
        by_function[name]+=n
        trail=[]
        while f:
            trail.append(frames[f][1])
            f=parent.get(f)
        callers.update({v:n for v in set(trail)})
        stacks[' <- '.join(trail[:7])]+=n
    samples.append(busy)
assert samples
json.dump(dict(active=sorted(samples),files=by_file.most_common(1000),own=by_function.most_common(2500),total=callers.most_common(3000),stacks=stacks.most_common(3000)),sys.stdout)
