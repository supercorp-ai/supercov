set -e
B=$PWD/target/measure/supercov; PERF=$(ls /usr/lib/linux-tools/*/perf | head -1)
F="-DCMAKE_BUILD_TYPE=Debug -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_C_COMPILER=clang-18 -DCMAKE_CXX_COMPILER=clang++-18"
cd $RUNNER_TEMP
git clone -q --depth 1 -b v1.7.18 https://github.com/DaveGamble/cJSON cjson; (cd cjson; cmake -S . -B build $F -DENABLE_CJSON_UTILS=ON >/dev/null)
git clone -q --depth 1 -b 0.8.0 https://github.com/jbeder/yaml-cpp yaml; (cd yaml; cmake -S . -B build $F -DYAML_CPP_BUILD_TOOLS=OFF -DYAML_CPP_BUILD_TESTS=ON > /dev/null)
for p in cjson yaml; do
  cd $RUNNER_TEMP/$p; echo "#### $p"
  T='sh -c "cmake --build build -j4 && ctest --test-dir build -j4"'
  for i in 1 2 3 4; do eval "$B -- $T" 2>&1 | grep timings; done
  sudo sysctl -q kernel.perf_event_paranoid=-1 kernel.kptr_restrict=0
  for i in $(seq 25); do eval "$PERF record -q -F 5000 -g --call-graph dwarf,16384 -o p$i.data -- $B -- $T" > /dev/null 2>&1; [ $i -ge 3 ] && break; done
  $PERF report -i p2.data --no-inline --stdio --no-children --comm supercov --sort symbol --percent-limit 1 -g none 2>/dev/null | grep -v '^#' | head -45
  echo "-- inclusive"; $PERF report -i p2.data --no-inline --stdio --children --comm supercov --sort symbol --percent-limit 3 -g none 2>/dev/null | grep supercov | grep -v "closure\|core::\|std::" | head -60
  echo "-- calls, main thread"; strace -r -e trace='!futex' -o st.txt $B -- sh -c "cmake --build build -j4 && ctest --test-dir build -j4" >/dev/null 2>&1; awk '$1>0.0015' st.txt | cut -c1-170 | head -40
  echo "-- counts"; strace -f -c -o c.txt $B -- true >/dev/null 2>&1; head -14 c.txt
done
