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
sudo mount -o remount,noatime / 2>/dev/null
echo "== env"; cd $W; env | grep -i supercov; cat build/tests/CMakeFiles/parse_number.dir/link.txt; cat $T/native/build/tests/CMakeFiles/parse_number.dir/link.txt
echo "== slow calls"
for v in native sc; do D=$T/$v; [ $v = sc ] && D=$W; cd $D; touch cJSON.c; strace -f -T -s 120 -e signal=none -e 'trace=!wait4,waitid,read,futex,poll,vfork,ppoll,pselect6' -o $T/$v.sl cmake --build build -j4 >/dev/null 2>&1; echo "-- $v"; python3 - $T/$v.sl <<'P'
import re,sys,collections
c=collections.Counter();n=collections.Counter();big=[]
for l in open(sys.argv[1],errors="replace"):
    m=re.match(r"\d+ +(?:<\.\.\. )?(\w+).*<([\d.]+)>$",l.strip())
    if m: c[m[1]]+=float(m[2]); n[m[1]]+=1; big.append((float(m[2]),l.strip()[:170]))
print([(k,n[k],round(v,3)) for k,v in c.most_common(14)])
for b in sorted(big,reverse=True)[:12]: print("  ",b)
P
done
echo "== without the launcher"; cd $W; grep -rl supercov-compiler build --include=build.make | xargs sed -i 's#[^ ]*/tools/supercov-compiler ##'; mk sc nolauncher
