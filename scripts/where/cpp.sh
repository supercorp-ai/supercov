T=$RUNNER_TEMP; mkdir -p $T/bin; gh run download 52423104006 --repo $GITHUB_REPOSITORY -n supercov -D $T/bin; chmod +x $T/bin/*; SC=$(ls $T/bin/supercov* | head -1)
export CC=clang CXX=clang++; clang --version | head -1; nproc
for v in plain native sc; do git clone -q --depth 1 -b v1.7.18 https://github.com/DaveGamble/cJSON $T/$v 2>/dev/null; cd $T/$v; F=; [ $v = native ] && F="-fprofile-instr-generate -fcoverage-mapping"; cmake -S . -B build -DENABLE_CJSON_UTILS=ON -DCMAKE_C_FLAGS="$F" -DCMAKE_EXE_LINKER_FLAGS="$F" >/dev/null 2>&1; done
now(){ date +%s%N; }
B="cmake --build build -j4 && ctest --test-dir build -j4"
echo "== whole"
for i in 1 2 3 4 5 6; do for v in plain native sc; do cd $T/$v; echo "/* $i */" >> cJSON.c; a=$(now); if [ $v = sc ]; then $SC -- sh -c "$B" > $T/$v.log 2>&1; else sh -c "$B" > $T/$v.log 2>&1; fi; s=$?; b=$(now); echo "$v $i $(( (b-a)/1000000 )) ms exit $s $(grep -a 'timings' $T/$v.log | cut -c20-)"; done; done
W=$(ls -d $T/sc/.supercov/workspaces/workspace/sc); 
mk(){ for i in 1 2 3 4 5; do for v in $1; do D=$T/$v; [ $v = sc ] && D=$W; cd $D; touch cJSON.c; /usr/bin/time -f "$2 $v wall %e user %U sys %S vol %w invol %c in %I out %O maj %F" cmake --build build -j4 >/dev/null 2>$T/t; tail -1 $T/t; done; done; }
mk "native sc" disk
L=$(ls $T/sc/.supercov/workspaces/workspace/.sc.cpp/tools/supercov-compiler); R=$(readlink $L)
echo "== sizes"; ls -l $W/build/tests/CMakeFiles/parse_number.dir/ $T/native/build/tests/CMakeFiles/parse_number.dir/ | grep "\.o"
printf '#!/bin/sh\nexec "$@" -w\n' > $T/ex.sh; printf '#!/bin/sh\n"$@" -w 2>/tmp/x.$$\nr=$?\nrm /tmp/x.$$\nexit $r\n' > $T/wait.sh; chmod +x $T/*.sh
uname -r; ls -lL $R; cat /sys/kernel/debug/sched/features 2>/dev/null
TR=/sys/kernel/tracing; sudo mount -t tracefs none $TR 2>/dev/null
cat > $T/an.py <<'P'
import re,sys,collections
f=sys.argv[1]
state={};start={};lat=collections.Counter();latn=collections.Counter();run=collections.Counter();cur={};idle=collections.Counter();wake={};t0=t1=None;block=collections.Counter()
runnable=set();last=None;ncpu=set();waste=0
off={}
E=[]
for l in open(f,errors="replace"):
    m=re.match(r"\s*(.+)-(\d+)\s+\[(\d+)\]\s+\S*\s*([\d.]+): (\w+): (.*)",l)
    if not m: continue
    E.append((float(m[4]),int(m[3]),m[5],m[6]))
for t,c,e,x in E:
    t0=t0 or t; t1=t; ncpu.add(c)
    if last is not None:
        w=sum(1 for p in wake if p in wake); running=sum(1 for v in cur.values() if v)
        idl=len(ncpu)-running
        if w and idl>0: waste+=(t-last)*min(w,idl)
        idle[idl]+=t-last
    last=t
    if e=="sched_switch":
        m=re.match(r"prev_comm=(.*) prev_pid=(\d+) prev_prio=\d+ prev_state=(\S+) ==> next_comm=(.*) next_pid=(\d+)",x)
        pc,pp,ps,nc,np=m[1],int(m[2]),m[3],m[4],int(m[5])
        if pp:
            if pp in start: run[pc]+=t-start.pop(pp)
            if ps.startswith("R"): wake[pp]=t
            else: off[pp]=(t,ps)
        cur[c]=np
        if np:
            start[np]=t
            if np in wake: lat[nc]+=t-wake[np]; latn[nc]+=1; del wake[np]
    elif e in("sched_wakeup","sched_wakeup_new"):
        m=re.search(r"comm=(.*) pid=(\d+)",x); p=int(m[2])
        if p not in cur.values(): wake.setdefault(p,t)
        if p in off:
            a,s=off.pop(p)
            if s.startswith("D"): block[m[1]+" D"]+=t-a
print(f"wall {t1-t0:.3f} idle-cpus {[ (k,round(v,3)) for k,v in sorted(idle.items())]} runnable-while-idle {waste:.3f}")
print("  run",[(k,round(v,3)) for k,v in run.most_common(8)])
print("  waited",[(k,latn[k],round(v,3)) for k,v in lat.most_common(8)])
print("  disk-blocked",[(k,round(v,3)) for k,v in block.most_common(8)])
P
tr(){ cd $W; touch cJSON.c; sudo sh -c "echo 0 > $TR/tracing_on; echo > $TR/trace; echo 40000 > $TR/buffer_size_kb; for e in sched_switch sched_wakeup sched_wakeup_new; do echo 1 > $TR/events/sched/\$e/enable; done; echo 1 > $TR/tracing_on"; cmake --build build -j4 >/dev/null 2>&1; sudo sh -c "echo 0 > $TR/tracing_on; cat $TR/trace > $T/trace.txt; chmod 644 $T/trace.txt"; echo "-- $1"; python3 $T/an.py $T/trace.txt; }
cat > $T/st.py <<'P'
import subprocess,os,sys,time
def cpu(name):
    n=0
    for p in os.listdir("/proc"):
        if p.isdigit():
            try:
                s=open(f"/proc/{p}/stat").read(); c=s[s.index("(")+1:s.rindex(")")]
                if c.startswith(name): f=s[s.rindex(")")+2:].split(); n+=int(f[11])+int(f[12])
            except OSError: pass
    return n/os.sysconf("SC_CLK_TCK")
for label,cmd in [a.split("=",1) for a in sys.argv[1:]]:
    a=cpu("provjobd"); t=time.time()
    for _ in range(100): subprocess.run(cmd.split(),stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
    w=time.time()-t; time.sleep(1.5); print(f"{label:22} {os.path.getsize(cmd.split()[0])/1e6:7.1f} MB  100 starts {w:.2f} s, agent cpu {cpu('provjobd')-a:.2f} s")
P
cp $R $T/bin/stripped; strip $T/bin/stripped
printf 'int main(){return 0;}' > $T/s.c; clang -o $T/small $T/s.c
for n in 5 20 50; do cp $T/small $T/pad$n; head -c ${n}000000 /dev/urandom >> $T/pad$n; done
ln -s $R $T/linked; mkdir -p $T/hid && cp $R $T/hid/supercov
python3 $T/st.py true=/usr/bin/true small=$T/small pad5=$T/pad5 pad20=$T/pad20 pad50=$T/pad50 "supercov=$R --version" "link=$T/linked --version" "stripped=$T/bin/stripped --version" "clang=/usr/bin/clang --version"
ls -l $(readlink -f /usr/bin/clang); ps aux | grep -i prov | head -3 | cut -c1-150
