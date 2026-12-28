set -e
B=$PWD/target/measure/supercov; PERF=$(ls /usr/lib/linux-tools/*/perf | head -1)
F="-DCMAKE_BUILD_TYPE=Debug -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_C_COMPILER=clang-18 -DCMAKE_CXX_COMPILER=clang++-18"
cd $RUNNER_TEMP
git clone -q --depth 1 -b v1.7.18 https://github.com/DaveGamble/cJSON cjson; (cd cjson; cmake -S . -B build $F -DENABLE_CJSON_UTILS=ON >/dev/null)
git clone -q --depth 1 -b 0.8.0 https://github.com/jbeder/yaml-cpp yaml; (cd yaml; cmake -S . -B build $F -DYAML_CPP_BUILD_TOOLS=OFF -DYAML_CPP_BUILD_TESTS=ON > /dev/null)
for p in cjson yaml; do
  cd $RUNNER_TEMP/$p; echo "#### $p"
  T='sh -c "cmake --build build -j4 && ctest --test-dir build -j4"'
  for i in 1 2 3; do eval "$B -- $T" >/dev/null 2>&1; done
  for i in $(seq 15); do eval "$B -- $T" 2>&1 | grep "^LAP" ; done | awk '{v=$NF; $NF=""; $1=""; if(!($0 in a)) o[++n]=$0; a[$0]=a[$0]" "v} END{for(i=1;i<=n;i++){k=split(a[o[i]],x," "); for(p=1;p<k;p++) for(q=p+1;q<=k;q++) if(x[q]+0<x[p]+0){t=x[p];x[p]=x[q];x[q]=t}; m=x[int((k+1)/2)]; if(m>0.3) printf "%7.2f %s\n", m, o[i]}}'
done
