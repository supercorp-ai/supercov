import subprocess,sys,time,os,statistics as st
f,n,D=sys.argv[1],int(sys.argv[2]),sys.argv[3]; cmd=sys.argv[4:]; t=open(f).read(); R={}
os.environ.update(AHEAD_DIR=D,AHEAD_KEEP='/tmp/ahead')
arms={'plain':[],'pass':['-toolexec='+D+'/pass.sh'],'ahead':['-toolexec='+D+'/ahead.sh']}
try:
    for i in range(n+2):
        for who in sorted(arms,key=lambda w:hash((i,w))):
            open(f,'w').write(t+f"\nfunc Edited{int(time.time()*1e6)}(a int) int {{ if a > {i} {{ return 1 }}; return {i} }}\n")
            os.environ['AHEAD_RUN']=str(time.time()); s=time.time(); p=subprocess.run(cmd[:2]+arms[who]+cmd[2:],capture_output=True,text=True); w=(time.time()-s)*1000
            if i<2: 
                if p.returncode: print(who,p.stdout[-600:],p.stderr[-600:])
                continue
            R.setdefault(who,[]).append(w)
finally: open(f,'w').write(t)
for who,r in R.items(): print(f"RES {who:6} {st.median(r):8.1f} least {min(r):8.1f}")
print('RES vs plain', {w:round(st.median(x-y for x,y in zip(R[w],R['plain'])),1) for w in arms})
print('RES log',subprocess.run('sort /tmp/ahead/log | uniq -c',shell=True,capture_output=True,text=True).stdout)
