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
for r in 1 2; do
rm $L; cp $T/ex.sh $L; echo "== exec"; mk sc exec
cd $W; touch tests/parse_number.c; cmake --build build --target parse_number 2>&1 | tail -3
rm $L; cp $T/wait.sh $L; echo "== wait"; mk sc wait
rm $L; ln -s $R $L; echo "== supercov"; mk sc supercov
echo "== native again"; mk native native; mk plain plain
done
echo "== perf"; cat /sys/devices/system/cpu/cpu0/topology/thread_siblings_list; lscpu | grep -i "model name\|thread\|cache"
