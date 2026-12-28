set -e
B=$PWD/target/measure/supercov
F="-DCMAKE_BUILD_TYPE=Debug -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_C_COMPILER=clang-18 -DCMAKE_CXX_COMPILER=clang++-18"
cd $RUNNER_TEMP
git clone -q --depth 1 -b v1.7.18 https://github.com/DaveGamble/cJSON cjson; (cd cjson; cmake -S . -B build $F -DENABLE_CJSON_UTILS=ON >/dev/null)
git clone -q --depth 1 -b 0.8.0 https://github.com/jbeder/yaml-cpp yaml; (cd yaml; cmake -S . -B build $F -DYAML_CPP_BUILD_TOOLS=OFF -DYAML_CPP_BUILD_TESTS=ON > /dev/null)
for p in cjson yaml; do
  cp -r $p $p-llvm
  (cd $p-llvm; rm -r build; cmake -S . -B build $F -DCMAKE_C_FLAGS="-fprofile-instr-generate -fcoverage-mapping" -DCMAKE_CXX_FLAGS="-fprofile-instr-generate -fcoverage-mapping" $([ $p = yaml ] && echo -DYAML_CPP_BUILD_TOOLS=OFF -DYAML_CPP_BUILD_TESTS=ON || echo -DENABLE_CJSON_UTILS=ON) >/dev/null)
done
cat > $RUNNER_TEMP/t.sh <<'X'
a=$(date +%s%N); cmake --build build -j4 >/dev/null; b=$(date +%s%N); ctest --test-dir build -j4 >/dev/null; c=$(date +%s%N)
echo "SPLIT $(( (b-a)/1000 )) $(( (c-b)/1000 ))"
X
med() { grep SPLIT | awk '{b[NR]=$2; t[NR]=$3} END{n=asort(b); asort(t); printf "build check %.1f ms, tests %.1f ms\n", b[int((n+1)/2)]/1000, t[int((n+1)/2)]/1000}'; }
sudo apt-get install -y -qq gawk >/dev/null
for p in cjson yaml; do
  echo "#### $p"
  (cd $p; for i in 1 2; do sh $RUNNER_TEMP/t.sh >/dev/null; done; for i in $(seq 15); do sh $RUNNER_TEMP/t.sh; done | (echo -n "plain: "; med))
  (cd $p-llvm; for i in 1 2; do sh $RUNNER_TEMP/t.sh >/dev/null 2>&1; done; for i in $(seq 15); do sh $RUNNER_TEMP/t.sh; done | (echo -n "clang: "; med))
  (cd $p; for i in 1 2 3; do $B -- sh $RUNNER_TEMP/t.sh >/dev/null 2>&1; done; for i in $(seq 15); do $B -- sh $RUNNER_TEMP/t.sh 2>/dev/null; done | (echo -n "supercov: "; med))
done
cd yaml; strace -f -c -o /tmp/st $B -- sh $RUNNER_TEMP/t.sh >/dev/null 2>&1; head -25 /tmp/st
strace -f -tt -e trace=execve,exit_group -o /tmp/ex $B -- sh $RUNNER_TEMP/t.sh >/dev/null 2>&1; grep -v ENOENT /tmp/ex | cut -c1-170 | tail -60
