"""Reproduce the two tools' different detections on physical source files."""
from pathlib import Path
import collections,json,os,subprocess,sys

def require(test,reason):
    if not test: raise ValueError(reason)
def read(file):
    return json.loads(file.read_text())
def lines(file):
    return [json.loads(line) for line in file.read_text().splitlines()]
def detected(label):
    require(label in {'killed','timeout','survived','no-coverage','no tests','equivalent'}, label)
    return label in {'killed','timeout'}
def replace(text,edit):
    def offset(pair):
        line,column=pair
        starts=[0]+[i+1 for i,c in enumerate(text) if c=='\n']
        pos=starts[line-1]+column-1
        require(line>=1 and column>=1 and pos<(starts+[len(text)+1])[line],pair)
        return pos
    a,b=offset(edit['start']),offset(edit['end'])
    require(a<=b,edit)
    return text[:a]+edit['text']+text[b:]
def main():
    directory,src,out=[Path(x).resolve() for x in sys.argv[1:]]
    names=lines(out/'ids.jsonl')
    plan={r['mutmut']:r for r in names}
    ids={r['id'] for r in names}
    require(len(names)==len(ids)==len(plan)>0, "plan")
    observations=collections.defaultdict(list)
    for i in range(1,6):
        m=read(directory/f'mutmut-{i}/mutmut-results.json')
        s=read(directory/f'supercov-{i}/strong-mutation.json')['mutants']
        require(s.keys()==ids and m.keys()==plan.keys(), "mismatched ids")
        for n,row in plan.items():
            observations[n].append([m[n],s[row['id']]['status']])
    check=[n for n,pairs in observations.items() if any(detected(a)!=detected(b) for a,b in pairs)]
    report={'commit':subprocess.check_output(['git','rev-parse','HEAD'],cwd=src,text=True).strip(),
            'mutants':len(plan),'disputed':len(check),'records':[]}
    def run(label):
        log=out/(label+'.log')
        cmd=['timeout','120','python','-m','pytest','-q','-p','no:cacheprovider']
        env={**os.environ,'PYTHONDONTWRITEBYTECODE':'1','PYTHONPYCACHEPREFIX':str(out/'fresh'/label)}
        with log.open('wb') as stream:
            return subprocess.run(cmd,cwd=src,env=env,stdout=stream,stderr=subprocess.STDOUT).returncode
    def save():
        (out/'results.json').write_text(json.dumps(report,indent=2)+'\n')
    for attempt in range(3):
        require(run(f'control-{attempt}')==0,'plain controls failed')
        for i,n in enumerate(check):
            row=plan[n]
            target=(src/row['file']).resolve()
            require(target.is_relative_to(src) and target.suffix=='.py',row)
            original=target.read_bytes()
            changed=replace(original.decode(),row['edit']).encode()
            require(original!=changed,'no edit')
            label=f'{attempt}-{i}'
            try:
                target.write_bytes(changed)
                status=run(label)
            finally:
                target.write_bytes(original)
            control=run(label+'-plain')
            record=dict(name=n,id=row['id'],paired=observations[n],trial=label,status=status,control=control)
            print(record,flush=True)
            report['records'].append(record)
            save()
            require(control==0,'post-edit control failed')
    save()
    subprocess.run(['git','diff','--exit-code','--','*.py'],cwd=src,check=True)
if __name__=='__main__':main()
