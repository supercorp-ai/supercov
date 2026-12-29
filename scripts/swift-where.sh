set -u
O=$RUNNER_TEMP/out; mkdir -p $O/out; cd scripts/rw; cp -r in $O/
H=$(swiftc -print-target-info | python3 -c "import json,sys;print(json.load(sys.stdin)['paths']['runtimeResourcePath'])")/host
for j in one two; do sed "s#@/#$O/#g" $j.json > $O/$j.json; done
b(){ n=$1; shift; s=$(date +%s.%N); swiftc -wmo -suppress-warnings -module-name SupercovRewriter -I $H -L $H -Xlinker -rpath -Xlinker $H "$@" -o $O/$n 2>&1 | head -20 | sed 's/^/RES /'; echo "RES built $n $(echo "$(date +%s.%N)-$s"|bc)"; }
b warm -Onone old/*.swift; b old -Onone old/*.swift; b new -Onone new/*.swift; b opt -O new/*.swift
b stat -Onone -static-stdlib new/*.swift
for n in old new; do echo "RES $n $(ldd $O/$n | awk '{print $1}' | grep -i 'found\|icu\|swift' | tr '\n' ' ')"; done
python3 - $O <<'P'
import subprocess as sp,time,statistics as s,sys,os
O=sys.argv[1]; r={}
for i in range(25):
  for n in("old","new","opt","stat"):
    if not os.path.exists(f"{O}/{n}"): continue
    for j in("none","one","two"):
      a=time.time(); p=sp.run([f"{O}/{n}",f"{O}/{j}.json",f"{O}/{n}-{j}.out"],capture_output=True); r.setdefault((n,j),[]).append(time.time()-a)
      if i==0: print("RES",n,j,p.returncode,p.stderr[:150])
for k,v in r.items(): print("RES",*k,round(s.median(v)*1000,1),"ms")
import json
for j in("one","two"): print("RES same",json.load(open(f"{O}/old-{j}.out"))==json.load(open(f"{O}/new-{j}.out")))
P
