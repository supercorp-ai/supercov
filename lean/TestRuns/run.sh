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
# COMPILE_ONLY=<file>: translate and compile only, appending what it cost to <file> (no Node run).
compile_only=${COMPILE_ONLY:-}
[ -z "$compile_only" ] && (cd "$root" && node $nodeflags --experimental-test-module-mocks --test --test-concurrency=1 --test-reporter="$here/reporter.mjs" "$test") > "$work/node.jsonl" 2> "$work/node.err"
t1=$(python3 -c "import time; print(int(time.time()*1000))")
mkdir -p "$work/src"
targs=()
while IFS= read -r line; do targs+=("$line"); done < <(python3 "$here/prepare.py" "$root" "$test" "$work/src" "$lean_dir/shims")
"$bin" translate --link --out "$work/gen" --root "$work/src" "${targs[@]}" > "$work/translate.jsonl" 2> "$work/translate.err"
grep '"ok":false\|"init":false' "$work/translate.jsonl" > "$work/refused.jsonl"
files=$(python3 "$here/files.py" "$root")
# DEEP=1: no compile. Each module's Lean is converted once to the deep IR (named by its content,
# per converter version) and run by the IR evaluator, which is native code in JsLean.
if [ "${DEEP:-}" = 1 ]; then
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
  if [ -n "$compile_only" ]; then
    python3 - "$test" "$work/modules" "$work/misses" "$(( tc1 - tc0 ))" "$(wc -c < "$work/gen/Generated/Program.lean")" >> "$compile_only" <<'PY'
import json, sys
test, modules, misses, convert_ms, program_bytes = sys.argv[1:]
miss = set(l.strip().rsplit('/', 1)[-1][:-5] for l in open(misses) if l.strip())
mods = [dict(zip(['hash', 'name', 'bytes'], l.split())) for l in open(modules)]
for m in mods:
    m['bytes'] = int(m['bytes']); m['compiled'] = m['hash'] in miss
print(json.dumps({'file': test, 'deep': True, 'convert_ms': int(convert_ms), 'program_bytes': int(program_bytes),
                  'converted': sum(m['compiled'] for m in mods), 'modules': mods}))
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
  exit 0
fi
# Each module's Lean depends only on its own source, so it is compiled once, named by its
# content, and imported (shims and packages are the same for every test file); only the program
# that links them is elaborated per run.
# Compiled against this build of JsLean: the cache is per JsLean build.
jslean=$(cd "$lean_dir/.lake/build/lib/lean" && find JsLean.olean JsLean -name '*.olean' | sort | xargs cat | shasum -a 256 | cut -c1-16)
cache=${TESTRUNS_CACHE:-$lean_dir/.lake/testruns-cache}/$jslean
mkdir -p "$cache/TRC" "$cache/build/TRC"
imports=()
for f in "$work/gen"/Generated/M_*.lean; do
  h=H$(shasum -a 256 "$f" | cut -c1-24)
  imports+=("$h")
  echo "$h $(basename "$f" .lean) $(wc -c < "$f")" >> "$work/modules"
  if [ ! -f "$cache/build/TRC/$h.olean" ]; then
    { echo "import JsLean"; echo "set_option maxHeartbeats 0"; grep -v '^import ' "$f"; } > "$cache/TRC/$h.lean"
    echo "$h"
  fi
done > "$work/misses"
leanpath="$cache/build:$(cd "$lean_dir" && lake env printenv LEAN_PATH)"
leanbin=$(cd "$lean_dir" && lake env sh -c 'command -v lean')
# A module that does not compile is left out; the run then reports what it cannot find.
(cd "$lean_dir" && xargs -P "${TESTRUNS_JOBS:-4}" -I{} sh -c \
  'now() { python3 -c "import time; print(int(time.time()*1000))"; }; s=$(now); LEAN_PATH="$1" "$4" --root="$2" -o "$2/build/TRC/$3.olean.tmp" "$2/TRC/$3.lean" > "$2/TRC/$3.log" 2>&1 && mv "$2/build/TRC/$3.olean.tmp" "$2/build/TRC/$3.olean"; echo $(( $(now) - s )) > "$2/TRC/$3.ms"' \
  _ "$leanpath" "$cache" {} "$leanbin" < "$work/misses")
{ printf "import JsLean\n"
  for h in "${imports[@]}"; do echo "import TRC.$h"; done
  printf "set_option maxHeartbeats 0\n"
  grep -v '^import ' "$work/gen/Generated/Program.lean"
  sed -e "s#GLOBALS#__shims/node/globals.mjs#; s#TESTSHIM#__shims/node/test.mjs#g; s#TESTFILE#$test#; s#PROJECTROOT#$rootabs#" "$here/Run.lean.in" | python3 -c 'import sys; sys.stdout.write(sys.stdin.read().replace("FILES", sys.argv[1]))' "$files"; } > "$work/run.lean"
t2=$(python3 -c "import time; print(int(time.time()*1000))")
if [ -n "$compile_only" ]; then
  # The program that links the modules is elaborated on every run: time it on its own.
  (cd "$lean_dir" && LEAN_PATH="$leanpath" "$leanbin" "$work/run.lean") > "$work/elab.out" 2>&1
  t3=$(python3 -c "import time; print(int(time.time()*1000))")
  python3 - "$test" "$work/modules" "$work/misses" "$cache/TRC" "$(( t2 - t1 ))" "$(( t3 - t2 ))" "$(wc -c < "$work/run.lean")" >> "$compile_only" <<'PY'
import json, os, sys
test, modules, misses, trc, compile_ms, program_ms, program_bytes = sys.argv[1:]
miss = set(open(misses).read().split())
mods = []
for line in open(modules):
    h, name, size = line.split()
    ms = os.path.join(trc, h + '.ms')
    mods.append({'hash': h, 'name': name, 'bytes': int(size), 'compiled': h in miss,
                 'ms': int(open(ms).read()) if h in miss and os.path.exists(ms) else None})
print(json.dumps({'file': test, 'compile_ms': int(compile_ms), 'program_ms': int(program_ms),
                  'program_bytes': int(program_bytes), 'modules': mods}))
PY
  exit 0
fi
# JsLean as native code (its shared library loaded into the interpreter): only the translated
# modules are interpreted. TESTRUNS_NATIVE=0 interprets JsLean too.
native=()
if [ "${TESTRUNS_NATIVE:-1}" != 0 ] && (cd "$lean_dir" && lake build -q JsLean:shared >/dev/null 2>&1); then
  native=(--load-dynlib="$lean_dir/.lake/build/lib/libjslean_JsLean.dylib")
  [ -f "${native[0]#*=}" ] || native=(--load-dynlib="$lean_dir/.lake/build/lib/libjslean_JsLean.so")
fi
(cd "$lean_dir" && LEAN_PATH="$leanpath" "$leanbin" "${native[@]}" --run "$work/run.lean") > "$work/lean.jsonl" 2> "$work/lean.err"
t3=$(python3 -c "import time; print(int(time.time()*1000))")
python3 "$here/where.py" "$work/gen" "$work/lean.jsonl"
python3 "$here/compare.py" "$work/node.jsonl" "$work/lean.jsonl" "$work/refused.jsonl" \
  "$(( t1 - t0 ))" "$(( t3 - t2 ))" "$test" "$(( t2 - t1 ))" "$work/lean.err"
[ -n "$keep" ] && echo "work: $work"
