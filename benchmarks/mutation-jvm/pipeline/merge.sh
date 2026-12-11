#!/usr/bin/env bash
set -euo pipefail
cd "$RUNNER_TEMP/kotlinpoet"
out="$RUNNER_TEMP/merged"
mkdir "$out"
for archive in "$RUNNER_TEMP"/shards/*/run.tgz; do tar xzf "$archive"; done
inputs=(.supercov/runs/*)
[[ ${#inputs[@]} == 12 ]]
ids=("${inputs[@]##*/}")
/usr/bin/time -v -o "$out/merge.time" supercov merge "${ids[@]}"
mkdir "$RUNNER_TEMP/inputs"
mv "${inputs[@]}" "$RUNNER_TEMP/inputs/"
merged=(.supercov/runs/*)
[[ ${#merged[@]} == 1 ]]
du -ab "${merged[0]}" | sort -nr > "$out/bytes.txt"
/usr/bin/time -v -o "$out/query.time" supercov runs latest mutants --json --limit 0 > "$out/mutants.json"
cp "${merged[0]}/strong-mutation.json" "$out/verdicts.json"
