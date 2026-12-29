T=$RUNNER_TEMP; mkdir -p $T/bin; gh run download 52423104006 --repo $GITHUB_REPOSITORY -n supercov -D $T/bin; chmod +x $T/bin/*; SC=$(ls $T/bin/supercov* | head -1)
export CC=clang CXX=clang++; clang --version | head -1; nproc
for v in plain native sc; do git clone -q --depth 1 -b v1.7.18 https://github.com/DaveGamble/cJSON $T/$v 2>/dev/null; cd $T/$v; F=; [ $v = native ] && F="-fprofile-instr-generate -fcoverage-mapping"; cmake -S . -B build -DENABLE_CJSON_UTILS=ON -DCMAKE_C_FLAGS="$F" -DCMAKE_EXE_LINKER_FLAGS="$F" >/dev/null 2>&1; done
now(){ date +%s%N; }
B="cmake --build build -j4 && ctest --test-dir build -j4"
echo "== whole"
for i in 1 2 3 4 5 6; do for v in plain native sc; do cd $T/$v; echo "/* $i */" >> cJSON.c; a=$(now); if [ $v = sc ]; then $SC -- sh -c "$B" > $T/$v.log 2>&1; else sh -c "$B" > $T/$v.log 2>&1; fi; s=$?; b=$(now); echo "$v $i $(( (b-a)/1000000 )) ms exit $s $(grep -a 'timings' $T/$v.log | cut -c20-)"; done; done
W=$(ls -d $T/sc/.supercov/workspaces/workspace/sc); 
echo "== make alone, cpu and wall"
for i in 1 2 3; do for v in plain native sc; do D=$T/$v; [ $v = sc ] && D=$W; cd $D; touch cJSON.c; /usr/bin/time -f "$v wall %e user %U sys %S" cmake --build build -j4 >/dev/null 2>$T/t; tail -1 $T/t; done; done
echo "== the compiler the launcher starts"
cd $W; touch tests/parse_number.c; strace -f -s 400 -e trace=execve -o $T/ex cmake --build build --target parse_number >/dev/null 2>&1; grep -v ENOENT $T/ex | cut -c1-900 | head -40
cat > $T/t.py <<'P'
import subprocess,sys,time,os
def t(n,cmd,d,k=25):
    b=[];u=[]
    for i in range(k):
        r0=os.times(); a=time.perf_counter(); r=subprocess.run(cmd,cwd=d,shell=True,capture_output=True); b.append(time.perf_counter()-a); r1=os.times(); u.append(r1.children_user+r1.children_system-r0.children_user-r0.children_system)
        if r.returncode: print(n,r.stderr[:400]); return
    print(f"{n:28} wall {sorted(b)[k//2]*1000:6.1f}  cpu {sorted(u)[k//2]*1000:6.1f}")
T=os.environ["RUNNER_TEMP"]; W=sys.argv[1]
for v,root in (("plain",T+"/plain"),("native",T+"/native"),("sc",W)):
    for target in ("parse_number","minify_tests"):
        d=f"{root}/build/tests"; mk=open(f"{d}/CMakeFiles/{target}.dir/build.make").read(); fl=dict(l.split(" = ",1) if " = " in l else (l.split(" =")[0],"") for l in open(f"{d}/CMakeFiles/{target}.dir/flags.make").read().splitlines() if " =" in l)
        c=next(l for l in mk.splitlines() if " -c " in l and "cd " in l).strip()
        for k,x in fl.items(): c=c.replace(f"$({k})",x)
        t(f"{v} compile {target}",c.replace("&& ","&& ",1),d)
        lk=open(f"{d}/CMakeFiles/{target}.dir/link.txt").read().strip()
        t(f"{v} link {target}",lk,d)
        t(f"{v} run {target}",f"./{target}",d)
        print("   sizes",os.path.getsize(f"{d}/CMakeFiles/{target}.dir/{target}.c.o"),os.path.getsize(f"{d}/{target}"))
t("true","true",T); t("supercov --version",os.environ["SC"]+" --version",T)
P
echo "== single steps"; SC=$SC python3 $T/t.py $W
