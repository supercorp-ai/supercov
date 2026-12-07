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
# IR_ONLY=<file>: translate (with each module's IR) only, appending what it cost to <file> (no Node
# or Lean run).
ir_only=${IR_ONLY:-}
[ -z "$ir_only" ] && (cd "$root" && node $nodeflags --experimental-test-module-mocks --test --test-concurrency=1 --test-reporter="$here/reporter.mjs" "$test") > "$work/node.jsonl" 2> "$work/node.err"
t1=$(python3 -c "import time; print(int(time.time()*1000))")
mkdir -p "$work/src"
targs=()
while IFS= read -r line; do targs+=("$line"); done < <(python3 "$here/prepare.py" "$root" "$test" "$work/src" "$lean_dir/shims")
# Nothing is compiled: the translator writes each module's deep IR beside its Lean (gen/ir/), and
# the IR evaluator, native code in JsLean, runs it.
tt0=$(python3 -c "import time; print(int(time.time()*1000))")
"$bin" translate --link --ir --out "$work/gen" --root "$work/src" "${targs[@]}" > "$work/translate.jsonl" 2> "$work/translate.err"
tt1=$(python3 -c "import time; print(int(time.time()*1000))")
grep '"ok":false\|"init":false' "$work/translate.jsonl" > "$work/refused.jsonl"
files=$(python3 "$here/files.py" "$root")
sed -e "s#GLOBALS#__shims/node/globals.mjs#; s#TESTSHIM#__shims/node/test.mjs#g; s#TESTFILE#$test#; s#PROJECTROOT#$rootabs#" \
    -e "s#Program.progDispatch fuel#L.progDispatch fuel fuel#; s#Program.evaluate fuel#L.evaluate fuel fuel#g" \
    -e "s#Program.moduleIndex#L.moduleIndex#g; s#Program.callExport fuel#L.callExport fuel fuel#g" \
    -e "s#^def main : IO Unit := do#def main : IO Unit := do\n  let l0 ← IO.monoMsNow\n  let L ← Deep.loadProgram \"$work/gen/Generated/Program.lean\" \"$work/gen/ir\"\n  IO.eprintln s!\"deep load ms {(← IO.monoMsNow) - l0}\"#" \
    "$here/Run.lean.in" | python3 -c 'import sys; sys.stdout.write("import JsLean\n" + sys.stdin.read().replace("FILES", sys.argv[1]))' "$files" > "$work/run.lean"
t2=$(python3 -c "import time; print(int(time.time()*1000))")
if [ -n "$ir_only" ]; then
  python3 "$here/ir_cost.py" "$test" "$work/gen/Generated" "$work/translate.jsonl" "$(( tt1 - tt0 ))" >> "$ir_only"
  exit 0
fi
native=()
if [ "${TESTRUNS_NATIVE:-1}" != 0 ] && (cd "$lean_dir" && lake build -q JsLean:shared >/dev/null 2>&1); then
  native=(--load-dynlib="$lean_dir/.lake/build/lib/libjslean_JsLean.dylib")
  [ -f "${native[0]#*=}" ] || native=(--load-dynlib="$lean_dir/.lake/build/lib/libjslean_JsLean.so")
fi
(cd "$lean_dir" && lake env lean "${native[@]}" --run "$work/run.lean") > "$work/lean.jsonl" 2> "$work/lean.err"
t3=$(python3 -c "import time; print(int(time.time()*1000))")
python3 "$here/where.py" "$work/gen" "$work/lean.jsonl"
python3 "$here/compare.py" "$work/node.jsonl" "$work/lean.jsonl" "$work/refused.jsonl" \
  "$(( t1 - t0 ))" "$(( t3 - t2 ))" "$test" "$(( t2 - t1 ))" "$work/lean.err"
[ -n "$keep" ] && echo "work: $work"
