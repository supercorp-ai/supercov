#!/usr/bin/env bash
set -euo pipefail
out="$RUNNER_TEMP/results"
mkdir "$out"
cd "$RUNNER_TEMP/kotlinpoet"
tar xzf "$RUNNER_TEMP/baseline.tgz"
baseline=(.supercov/runs/*)
[[ ${#baseline[@]} == 1 ]]
python3 "$GITHUB_WORKSPACE/benchmarks/mutation-jvm/pipeline/groups.py" "$MODE" "$SHARD" > "$out/files"
options=()
while IFS= read -r f; do options+=(--file "$f"); done < "$out/files"
share=1/1
if [[ $MODE == native ]]; then share="$SHARD/12"; fi
cmd=(./gradlew --no-daemon -q --init-script "$GITHUB_WORKSPACE/benchmarks/mutation-jvm/mirror-init.gradle" -x spotlessCheck -x apiCheck :kotlinpoet:test)
supercov runs latest mutants test --shard "$share" "${options[@]}" --plan --json > "$out/plan.json"
/usr/bin/time -v -o "$out/pass.time" supercov mutants --shard "$share" "${options[@]}" --json -- "${cmd[@]}" > "$out/result.json"
for dir in .supercov/runs/*; do
  if [[ "$dir" != "${baseline[0]}" ]]; then
    cp "$dir/strong-mutation.json" "$out/verdicts.json"
    tar czf "$out/run.tgz" --exclude=query-index.v1.bin "$dir"
  fi
done
test -s "$out/run.tgz"
