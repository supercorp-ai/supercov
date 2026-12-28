import subprocess,sys,time,re,os
d=sys.argv[1]; cmd=sys.argv[2:]
t0=time.time(); p=subprocess.Popen(cmd,cwd=d,stdout=subprocess.DEVNULL,stderr=subprocess.STDOUT)
seen={}
while p.poll() is None:
    now=time.time()-t0
    out=subprocess.run(["ps","-axww","-o","pid=,time=,command="],capture_output=True,text=True).stdout
    for l in out.splitlines():
        m=re.match(r"\s*(\d+)\s+(\S+)\s+(.*)",l)
        if not m: continue
        pid,cpu,c=m.groups()
        if not re.search(r"swift-frontend|/clang|swiftc|swift-build|swift-driver|/ld|swift-package|swift-autolink|/rewriter|swift-test|xctest|supercov|SupercovRewriter|codesign|dsymutil|manifest",c) or "psb.py" in c: continue
        if pid not in seen:
            prog=os.path.basename(c.split()[0]); mod=re.search(r"-module-name (\S+)",c)
            prim=re.findall(r"-primary-file (\S+)",c)
            what="emit-module" if "-emit-module " in c and not prim else ("scan" if "scan-dep" in c else ("pcm" if "emit-pcm" in c or "-emit-module-interface" in c or "compile-module-from-interface" in c else ("link" if "-o" in c and prog in("clang","ld","swiftc") else "")))
            seen[pid]=[now,now,cpu,prog,mod[1] if mod else "",what,len(prim), "" if mod else c[-60:]]
        seen[pid][1]=now; seen[pid][2]=cpu
    time.sleep(0.02)
print("total",round(time.time()-t0,2))
for v in sorted(seen.values()):
    if v[1]-v[0]>0.1: print("%6.2f %6.2f %5.2f %-16s %-28s %-12s %d %s"%(v[0],v[1],v[1]-v[0],*v[3:]))
