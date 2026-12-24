#!/usr/bin/env bash
# Times mutmut and Supercov over one corpus project in turns on one machine,
# the order swapped every round: two jobs of one runner type can differ by
# more than the tools do. Each tool has a checkout and environment of its own,
# since mutmut's configuration is written into the project.
#   paired.sh <project> <dir> <supercov> <out> <rounds>
# Writes <out>/times.jsonl, a line per run.
set -euo pipefail
project=$1 dir=$2 supercov=$3 out=$4 rounds=$5
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$out"
for tool in mutmut supercov; do
  "$here/setup.sh" "$project" "$dir/$tool"
  # The suite once first, so neither tool is the one to compile its bytecode.
  (cd "$dir/$tool/src" && PATH="$dir/$tool/.venv/bin:$PATH" python -m pytest -q -p no:cacheprovider > /dev/null 2>&1) || true
done
for round in $(seq "$rounds"); do
  tools="mutmut supercov"
  [ $((round % 2)) = 0 ] && tools="supercov mutmut"
  for tool in $tools; do
    if [ "$tool" = mutmut ]; then
      "$here/run-mutmut.sh" "$project" "$dir/mutmut" "$out/mutmut-$round" > /dev/null
    else
      "$here/run-supercov.sh" "$project" "$dir/supercov" pytest "$supercov" "$out/supercov-$round" > /dev/null
    fi
    python3 - "$out" "$tool" "$round" <<'PY' | tee -a "$out/times.jsonl"
import json, sys
out, tool, round_ = sys.argv[1:]
timing = json.load(open(f"{out}/{tool}-{round_}/{'mutmut-' if tool == 'mutmut' else ''}timing.json"))
seconds = timing["seconds"] if tool == "mutmut" else timing["measureSeconds"] + timing["strongSeconds"]
print(json.dumps({"tool": tool, "round": int(round_), "seconds": round(seconds, 2), **timing}))
PY
  done
done
