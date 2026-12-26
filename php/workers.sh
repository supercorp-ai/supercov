#!/usr/bin/env bash
# The workers of a mutation run, each in a copy of the project of its own.
#
#   workers.sh copy <copy> <workers>
#   workers.sh run <copy> <workers> <out> <command>...
set -euo pipefail
what=$1 copy=$2 workers=$3
if [ "$what" = copy ]; then
  for ((i = 0; i < workers; i++)); do
    rm -rf "$copy.$i" && mkdir "$copy.$i"
    # Dependencies are linked, what tests can write over is not.
    find "$copy" -mindepth 1 -maxdepth 1 \( -name vendor -o -name .git \) -exec cp -al -t "$copy.$i" {} +
    find "$copy" -mindepth 1 -maxdepth 1 ! -name vendor ! -name .git -exec cp -a -t "$copy.$i" {} +
  done
  exit
fi
out=$4; shift 4
touch "$out/records.jsonl"
for ((i = 0; i < workers; i++)); do
  ( cd "$copy.$i" && SUPERCOV_SLOT=$i SUPERCOV_ROOT=$copy TEST_TOKEN=$((i + 1)) "$@" > "$out/worker-$i.log" 2>&1 || echo "worker $i: exit $?" >> "$out/crash.txt" ) &
done
wait
python3 - "$out" <<'PY'
import glob, json, sys
clock, results = {}, []
for path in sorted(glob.glob(sys.argv[1] + "/results-*.json")):
    part = json.load(open(path))
    results += part["results"]
    for key, value in part["clock"].items():
        clock[key] = max(value, clock.get(key, 0)) if key in ("suite", "baseline", "mutants") else value + clock.get(key, 0)
json.dump({"clock": clock, "results": results}, open(sys.argv[1] + "/results.json", "w"))
PY
[ ! -f "$out/crash.txt" ]
