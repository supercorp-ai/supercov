#!/usr/bin/env bash
# Run a node:test file in Node and, translated with the platform shims, in Lean, and compare
# the tests' outcomes. Usage (from lean/): TestRuns/run.sh <project root> <test file, relative>
set -u
here=$(cd "$(dirname "$0")" && pwd)
lean_dir=$(dirname "$here")
bin="$lean_dir/../target/debug/supercov-lean"
root=$1; test=$2
work=$(mktemp -d)
keep=${KEEP:-}
[ -z "$keep" ] && trap 'rm -r "$work"' EXIT
stem=$(basename "$test"); stem=${stem%%.*}
t0=$(python3 -c "import time; print(int(time.time()*1000))")
rootabs=$(cd "$root" && pwd -P)
nodeflags=${NODE_FLAGS:-}
[ -z "$nodeflags" ] && [ -d "$root/node_modules/tsx" ] && nodeflags="--import tsx"
(cd "$root" && node $nodeflags --experimental-test-module-mocks --test --test-concurrency=1 --test-reporter="$here/reporter.mjs" "$test") > "$work/node.jsonl" 2> "$work/node.err"
t1=$(python3 -c "import time; print(int(time.time()*1000))")
mkdir -p "$work/src"
targs=()
while IFS= read -r line; do targs+=("$line"); done < <(python3 "$here/prepare.py" "$root" "$test" "$work/src" "$lean_dir/shims")
"$bin" translate --link --out "$work/gen" --root "$work/src" "${targs[@]}" > "$work/translate.jsonl" 2> "$work/translate.err"
grep '"ok":false\|"init":false' "$work/translate.jsonl" > "$work/refused.jsonl"
files=$(python3 "$here/files.py" "$root")
{ printf "import JsLean\nset_option maxHeartbeats 0\n"
  for f in "$work/gen"/Generated/M_*.lean "$work/gen/Generated/Program.lean"; do grep -v '^import ' "$f"; done
  sed -e "s#GLOBALS#__shims/node/globals.mjs#; s#TESTSHIM#__shims/node/test.mjs#g; s#TESTFILE#$test#; s#PROJECTROOT#$rootabs#" "$here/Run.lean.in" | python3 -c 'import sys; sys.stdout.write(sys.stdin.read().replace("FILES", sys.argv[1]))' "$files"; } > "$work/run.lean"
t2=$(python3 -c "import time; print(int(time.time()*1000))")
(cd "$lean_dir" && lake env lean --run "$work/run.lean") > "$work/lean.jsonl" 2> "$work/lean.err"
t3=$(python3 -c "import time; print(int(time.time()*1000))")
python3 "$here/where.py" "$work/gen" "$work/lean.jsonl"
python3 "$here/compare.py" "$work/node.jsonl" "$work/lean.jsonl" "$work/refused.jsonl" \
  "$(( t1 - t0 ))" "$(( t3 - t2 ))" "$test"
[ -n "$keep" ] && echo "work: $work"
