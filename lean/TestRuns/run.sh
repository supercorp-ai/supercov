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
# CONVERT_ONLY=<file>: translate and convert to IR only, appending what it cost to <file> (no Node
# or Lean run).
convert_only=${CONVERT_ONLY:-}
[ -z "$convert_only" ] && (cd "$root" && node $nodeflags --experimental-test-module-mocks --test --test-concurrency=1 --test-reporter="$here/reporter.mjs" "$test") > "$work/node.jsonl" 2> "$work/node.err"
t1=$(python3 -c "import time; print(int(time.time()*1000))")
mkdir -p "$work/src"
targs=()
while IFS= read -r line; do targs+=("$line"); done < <(python3 "$here/prepare.py" "$root" "$test" "$work/src" "$lean_dir/shims")
"$bin" translate --link --out "$work/gen" --root "$work/src" "${targs[@]}" > "$work/translate.jsonl" 2> "$work/translate.err"
grep '"ok":false\|"init":false' "$work/translate.jsonl" > "$work/refused.jsonl"
files=$(python3 "$here/files.py" "$root")
# Nothing is compiled: each module's Lean is converted once to the deep IR (named by its content,
# per converter version) and run by the IR evaluator, which is native code in JsLean.
irv=$(cat "$here/DeepConvert.lean" "$lean_dir/JsLean/Deep/IR.lean" | shasum -a 256 | cut -c1-16)
ircache=${TESTRUNS_IR_CACHE:-$lean_dir/.lake/testruns-ir}/$irv
mkdir -p "$ircache/src" "$work/ir"
: > "$work/misses"
for f in "$work/gen"/Generated/M_*.lean; do
  h=H$(shasum -a 256 "$f" | cut -c1-24)
  m=$(basename "$f" .lean)
  echo "$h $m $(wc -c < "$f")" >> "$work/modules"
  if [ ! -f "$ircache/$h.ir" ]; then cp "$f" "$ircache/src/$h.lean"; echo "$ircache/src/$h.lean" >> "$work/misses"; fi
  ln -s "$ircache/$h.ir" "$work/ir/$m.ir"
done
tc0=$(python3 -c "import time; print(int(time.time()*1000))")
# The program that links them is read from Program.lean when the run starts.
if [ -s "$work/misses" ]; then
  (cd "$lean_dir" && lake env lean --run TestRuns/DeepConvert.lean "$ircache" $(cat "$work/misses")) > "$work/convert.log" 2>&1
fi
tc1=$(python3 -c "import time; print(int(time.time()*1000))")
sed -e "s#GLOBALS#__shims/node/globals.mjs#; s#TESTSHIM#__shims/node/test.mjs#g; s#TESTFILE#$test#; s#PROJECTROOT#$rootabs#" \
    -e "s#Program.progDispatch fuel#L.progDispatch fuel fuel#; s#Program.evaluate fuel#L.evaluate fuel fuel#g" \
    -e "s#Program.moduleIndex#L.moduleIndex#g; s#Program.callExport fuel#L.callExport fuel fuel#g" \
    -e "s#^def main : IO Unit := do#def main : IO Unit := do\n  let l0 ← IO.monoMsNow\n  let L ← Deep.loadProgram \"$work/gen/Generated/Program.lean\" \"$work/ir\"\n  IO.eprintln s!\"deep load ms {(← IO.monoMsNow) - l0}\"#" \
    "$here/Run.lean.in" | python3 -c 'import sys; sys.stdout.write("import JsLean\n" + sys.stdin.read().replace("FILES", sys.argv[1]))' "$files" > "$work/run.lean"
t2=$(python3 -c "import time; print(int(time.time()*1000))")
if [ -n "$convert_only" ]; then
  python3 - "$test" "$work/modules" "$work/misses" "$(( tc1 - tc0 ))" "$(wc -c < "$work/gen/Generated/Program.lean")" >> "$convert_only" <<'PY'
import json, sys
test, modules, misses, convert_ms, program_bytes = sys.argv[1:]
miss = set(l.strip().rsplit('/', 1)[-1][:-5] for l in open(misses) if l.strip())
mods = [dict(zip(['hash', 'name', 'bytes'], l.split())) for l in open(modules)]
for m in mods:
  m['bytes'] = int(m['bytes']); m['converted'] = m['hash'] in miss
print(json.dumps({'file': test, 'convert_ms': int(convert_ms), 'program_bytes': int(program_bytes),
                'converted': sum(m['converted'] for m in mods), 'modules': mods}))
PY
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
