import re, os, json, statistics, subprocess, time, tempfile, pathlib, hashlib, difflib
from pathlib import Path
bins={k:Path(os.environ['RUNNER_TEMP'])/k/'supercov' for k in ('base','candidate')}
def run(v,*args):
    start=time.perf_counter()
    p=subprocess.run([bins[v], *args],cwd=root,capture_output=True,env=os.environ)
    elapsed=time.perf_counter()-start
    if p.returncode:
        print(p.stdout[-1200:],p.stderr[-1200:],flush=True)
        p.check_returncode()
    return elapsed,p.stdout

def create(lang,n,m):
    (root/'src').mkdir()
    if lang=='js':
        (root/'package.json').write_text('{"name":"demo","version":"1.0.0"}')
        (root/'src/cart.js').write_text(''.join(f'exports.f{i} = x => x >= {i} && x < {i+60} ? x + {i} : x - {i};\n' for i in range(m)))
        (root/'cart.test.js').write_text("""const test = require('node:test');
const assert = require('node:assert/strict');
const cart = require('./src/cart.js');
""" + ''.join(f'test("case {t}",()=>{{for(let i=0;i<{m};i++) assert.equal(cart["f"+i]({t}),{t}>=i && {t}<i+60 ? {t}+i:{t}-i);}});\n' for t in range(n)))
        return ['node','--test','cart.test.js']
    (root/'Cargo.toml').write_text('[package]\nname="demo"\nversion="0.1.0"\nedition="2021"\n')
    (root/'src/lib.rs').write_text(''.join(f'pub fn f{i}(x:i32)->i32 {{ if x >= {i} && x < {i+60} {{x+{i}}} else {{x-{i}}} }}\n' for i in range(m))+'#[cfg(test)] mod tests { use super::*;\n'+''.join(f'#[test] fn case_{t}(){{'+''.join(f'assert_eq!(f{i}({t}),{t+i if i<=t<i+60 else t-i});' for i in range(m))+'}\n' for t in range(n))+'}\n')
    return ['cargo','test','--lib']

for lang in ('js','rust'):
    root=Path(tempfile.mkdtemp())
    cmd=create(lang,4,800 if lang=='js' else 300)
    sec,_=run('base','--',*cmd)
    stored=next((root/'.supercov/runs').glob('*/run.json')).parent.name
    print(lang,'setup',sec,stored,flush=True)
    counts={v:[] for v in bins}
    indexes={v:[] for v in bins}
    for v in ['base','candidate','candidate','base']:
        scratch=Path(tempfile.mkdtemp())
        pr=subprocess.run([bins[v].parent/'publish_profile', scratch,root/'.supercov/runs'/stored,'5'],capture_output=True,text=True)
        if pr.returncode: print(pr.stderr[-1200:])
        pr.check_returncode()
        counts[v].extend(map(float,re.findall(r'publication ([0-9.]+)ms',pr.stderr)[1:]))
        index=next(scratch.glob('.supercov/runs/*/query-index*.bin'))
        indexes[v].append(hashlib.sha256(index.read_bytes()[4096:]).hexdigest())
    print(lang,'index payloads',indexes,flush=True)
    assert len(set(indexes['candidate']))==1
    if lang=='js': assert indexes['base']==indexes['candidate']
    print(lang,'publication ms',{v:statistics.median(c) for v,c in counts.items()},flush=True)
    index=root/'.supercov/runs'/stored/'query-index.v1.bin'
    for task,args in [('rebuild',['file','src/cart.js' if lang=='js' else 'src/lib.rs','--limit','0']),('warm',['file','src/cart.js' if lang=='js' else 'src/lib.rs','--limit','0'])]:
        timings={k:[] for k in bins}
        ref=None
        for v in ['base','candidate']+['base','candidate','candidate','base']*4:
            if task=='rebuild':
                index.unlink(missing_ok=True)
            if task=='warm':
                run(v,'runs',stored,*args,'--json')
            sec,data=run(v,'runs',stored,*args,'--json')
            timings[v].append(sec)
            if ref is None:
                obj=json.loads(data)
                if task=='plan':
                    count=sum(len(x.get('candidates',[])) for x in obj['mutants'])
                    print(lang,len(obj['tests']),'tests',len(obj['mutants']),'mutants',count,'candidates',flush=True)
                    assert count>0
                ref=data
            if ref!=data:
                print(lang,task,'DIFFER',flush=True)
                print(list(difflib.unified_diff(json.dumps(json.loads(ref),indent=1).splitlines(),json.dumps(json.loads(data),indent=1).splitlines(),n=1))[:18],flush=True)
                raise ValueError('different answers')
        print(lang,task,'identical',hashlib.sha256(ref).hexdigest(),{v: round(statistics.median(t[1:])*1000,3) for v,t in timings.items()},flush=True)
    for args in [[],['files'],['gaps'],['kinds'],['runners'],['scope']]:
        _,first=run('base','runs',stored,*args,'--json')
        _,second=run('candidate','runs',stored,*args,'--json')
        assert first==second,args
        print(lang,args,'identical',flush=True)
