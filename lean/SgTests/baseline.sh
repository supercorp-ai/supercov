#!/usr/bin/env bash
# The theorems' dependencies at the pinned commit (the state check-rev.sh starts from):
#   baseline.sh <supergateway clone> <state dir>   → <state dir>/deps.jsonl, <state dir>/baseline.json
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
lean="$(cd "$here/.." && pwd)"
repo="$(cd "$1" && pwd)"; state="$(mkdir -p "$2" && cd "$2" && pwd)"
routes="$(ls "$here"/data/routes-*.jsonl | head -1)"
pinned="${SUPERGATEWAY_SHA:-0e25afeeefe4000b2ef99a1b7aa38675464091f4}"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
files=$(python3 -c "import json,sys; print(' '.join(sorted({r['file'] for r in map(json.loads, open(sys.argv[1])) if r['route'] != 'not'})))" "$routes")
s0=$(date +%s)
mkdir -p "$work/rev" "$work/pinned"
git -C "$repo" archive "$pinned" src package.json | tar -x -C "$work/rev"
git -C "$repo" archive "$pinned" tests | tar -x -C "$work/pinned"
SG_TESTS_FROM="$work/pinned" "$here/gen.sh" "$work/rev" $files > "$work/gen.jsonl" 2>/dev/null
(cd "$lean" && lake build sg-screen SgTheorems.KTime > /dev/null 2>&1)
(cd "$lean" && SG_SKIP="${SG_SKIP:-}" .lake/build/bin/sg-screen $files > "$work/screen.jsonl")
node "$here/deps.mjs" record "$work/gen.jsonl" "$work/screen.jsonl" "$routes" > "$state/deps.jsonl"
echo "{\"baseline_s\": $(( $(date +%s) - s0 )), \"theorems\": $(wc -l < "$state/deps.jsonl")}" | tee "$state/baseline.json"
