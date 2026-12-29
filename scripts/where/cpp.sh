T=$RUNNER_TEMP; mkdir -p $T/bin; gh run download 52423104006 --repo $GITHUB_REPOSITORY -n supercov -D $T/bin; chmod +x $T/bin/*; SC=$(ls $T/bin/supercov* | head -1)
export CC=clang CXX=clang++; clang --version | head -1; nproc
for v in plain native sc; do git clone -q --depth 1 -b v1.7.18 https://github.com/DaveGamble/cJSON $T/$v 2>/dev/null; cd $T/$v; F=; [ $v = native ] && F="-fprofile-instr-generate -fcoverage-mapping"; cmake -S . -B build -DENABLE_CJSON_UTILS=ON -DCMAKE_C_FLAGS="$F" -DCMAKE_EXE_LINKER_FLAGS="$F" >/dev/null 2>&1; done
now(){ date +%s%N; }
B="cmake --build build -j4 && ctest --test-dir build -j4"
echo "== whole"
for i in 1 2 3 4 5 6; do for v in plain native sc; do cd $T/$v; echo "/* $i */" >> cJSON.c; a=$(now); if [ $v = sc ]; then $SC -- sh -c "$B" > $T/$v.log 2>&1; else sh -c "$B" > $T/$v.log 2>&1; fi; s=$?; b=$(now); echo "$v $i $(( (b-a)/1000000 )) ms exit $s $(grep -a 'timings' $T/$v.log | cut -c20-)"; done; done
W=$(ls -d $T/sc/.supercov/workspaces/workspace/sc); 
cat > $T/tl.py <<'P'
import re,sys,collections
S={};E={};last={}
L=[l for l in open(sys.argv[1],errors="replace")]
t0=None
for l in L:
    m=re.match(r"(\d+) +([\d.]+) (.*)",l)
    if not m: continue
    p,t,x=m[1],float(m[2]),m[3]; t0=t0 or t
    if x.startswith("execve(") and "ENOENT" not in x:
        a=re.findall(r'"((?:[^"\\]|\\.)*)"',x); S.setdefault(p,[]).append((t-t0,a))
    if "exited with" in x: E[p]=t-t0
R=[]
for p,v in S.items():
    t,a=v[-1]; n=a[0].split("/")[-1] if a else "?"
    o=a[a.index("-o")+1].split("/")[-1] if "-o" in a else ""
    R.append((v[0][0],E.get(p,0),n,o,len(v)))
R.sort(); tot=collections.Counter()
for s,e,n,o,k in R: tot[n]+=e-s
print("total",round(max(e for _,e,*_ in R),3),{k:round(v,2) for k,v in tot.most_common(8)})
for s,e,n,o,k in R:
    if o or n.startswith("supercov"): print(f"{s*1000:7.0f} {e*1000:7.0f} {(e-s)*1000:6.0f} {n} {o}")
P
for v in native sc; do D=$T/$v; [ $v = sc ] && D=$W; cd $D; touch cJSON.c; strace -f -ttt -s 300 -e trace=execve -e signal=none -o $T/$v.ex cmake --build build -j4 >/dev/null 2>&1; echo "== $v"; python3 $T/tl.py $T/$v.ex; done
cd $W; touch cJSON.c; strace -f -ttt -T -s 200 -e trace=flock,fcntl,futex,nanosleep,clock_nanosleep,poll -e signal=none -o $T/w.ex cmake --build build -j4 >/dev/null 2>&1; echo "== long waits"; python3 - $T/w.ex <<'P'
import re,sys
n=0
for l in open(sys.argv[1],errors="replace"):
    m=re.search(r"<([\d.]+)>$",l.strip())
    if m and float(m[1])>0.01 and n<60: n+=1; print(l.strip()[:220])
P
