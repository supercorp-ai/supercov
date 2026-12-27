# prototype: at the compile of p without its tests, start the one with them (as asked last time); at that one, wait for it
import os,sys,re,json,subprocess,shutil,time,hashlib
K=os.environ['AHEAD_KEEP']; a=sys.argv[1:]; p=a[a.index('-p')+1]; out=a[a.index('-o')+1]; ip=os.environ.get('TOOLEXEC_IMPORTPATH','')
test=ip.endswith('.test]'); os.makedirs(K,exist_ok=True); rec=f"{K}/{p.replace('/','_')}.json"; run=f"{K}/run-{os.environ['AHEAD_RUN']}-{p.replace('/','_')}"
bi=a.index('-buildid')+1; ci=a.index('-importcfg')+1
def key(args):
    x=list(args); work=os.path.dirname(os.path.dirname(x[x.index('-o')+1])); b=x[x.index('-buildid')+1]
    return [y.replace(b,'BID').replace(work,'WORK') for y in x if not y.startswith('-c=')]
HOLD='A'*20+'/'+'A'*20
if test and p!='main':
    cfg=''.join(l for l in open(a[ci]) if not l.startswith('packagefile '+p+'='))
    json.dump({'args':a,'cfg':cfg,'cwd':os.getcwd(),'env':dict(os.environ)},open(rec+'.new','w')); os.replace(rec+'.new',rec)
    if os.path.exists(run+'.asked'):
        q=json.load(open(run+'.asked'))
        if key(q['args'])==key(a) and q['cfg']==cfg:
            while not os.path.exists(run+'.done') : time.sleep(0.001)
            if open(run+'.done').read()=='0':
                b=open(run+'.a','rb').read(); old=q['bid'].encode(); new=a[bi].encode()
                assert len(old)==len(new),(old,new)
                open(out,'wb').write(b.replace(old,new)); print('AHEAD given',file=open(K+'/log','a')); sys.exit(0)
        else: print('AHEAD differs',[(u,v) for u,v in zip(key(q['args']),key(a)) if u!=v][:2],q['cfg']==cfg,file=open(K+'/log','a'))
elif os.path.exists(rec) and not test:
    q=json.load(open(rec)); x=q['args']; b=x[x.index('-buildid')+1]
    # an id of the same length nobody else has
    hold=re.sub(r'[^/]','A',b); json.dump({**q,'bid':hold},open(run+'.asked.new','w')); os.replace(run+'.asked.new',run+'.asked')
    open(run+'.cfg','w').write(q['cfg']); y=list(x); y[y.index('-buildid')+1]=hold; y[y.index('-importcfg')+1]=run+'.cfg'; y[y.index('-o')+1]=run+'.a'
    if os.fork()==0:
        os.setsid(); n=os.open('/dev/null',os.O_RDWR); [os.dup2(n,i) for i in (0,1,2)]
        c=subprocess.run(y,cwd=q['cwd'],env=q['env'],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL).returncode
        open(run+'.done.new','w').write(str(c)); os.replace(run+'.done.new',run+'.done'); os._exit(0)
os.execv(a[0],a)
