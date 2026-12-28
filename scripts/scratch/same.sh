set -e
R=$PWD; B=$RUNNER_TEMP/b; O=$RUNNER_TEMP/out; mkdir -p $O
F="-DCMAKE_BUILD_TYPE=Debug -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_C_COMPILER=clang-18 -DCMAKE_CXX_COMPILER=clang++-18"
cd $RUNNER_TEMP
git clone -q --depth 1 -b v1.7.18 https://github.com/DaveGamble/cJSON cjson; (cd cjson; cmake -S . -B build $F -DENABLE_CJSON_UTILS=ON >/dev/null)
git clone -q --depth 1 -b 0.8.0 https://github.com/jbeder/yaml-cpp yaml; (cd yaml; cmake -S . -B build $F -DYAML_CPP_BUILD_TOOLS=OFF -DYAML_CPP_BUILD_TESTS=ON >/dev/null)
git clone -q --depth 1 -b 11.0.2 https://github.com/fmtlib/fmt fmt; (cd fmt; cmake -S . -B build $F >/dev/null)
bad=0
for p in cjson yaml; do
  P=$RUNNER_TEMP/$p; cd $P
  for v in old old2 new; do
    b=$B/${v%2}
    $b -- sh -c "cmake --build build -j4 && ctest --test-dir build -j4" > $O/$p-$v.log 2>&1 || { tail -30 $O/$p-$v.log; exit 1; }
    id=$(ls -t .supercov/runs | grep ^run_ | head -1)
    node $R/scripts/speed/answers.mjs $B/old $P $id $O/$p-$v.json --quick
    echo "$p $v $id $(wc -c < $O/$p-$v.json) bytes"
  done
  for v in old2 new; do
    if node $R/scripts/speed/canonical-answers.mjs $O/$p-old.json $O/$p-$v.json > $O/$p-$v.diff 2>&1; then echo "$p old/$v: equal: $(tail -1 $O/$p-$v.diff)"; else echo "$p old/$v: DIFFERENT"; head -c 3000 $O/$p-$v.diff; bad=1; fi
  done
done
P=$RUNNER_TEMP/fmt; cd $P
for i in $(seq 12); do for v in old new; do
  $B/$v -- sh -c "cmake --build build -j4 && ctest --test-dir build -j4" > $O/fmt.log 2>&1 || { tail -30 $O/fmt.log; exit 1; }
  id=$(ls -t .supercov/runs | grep ^run_ | head -1)
  node $R/scripts/speed/answers.mjs $B/old $P $id $RUNNER_TEMP/fmt-$v-$i.json --quick >/dev/null
done; done
python3 $R/scripts/scratch/varies.py $RUNNER_TEMP
exit $bad
