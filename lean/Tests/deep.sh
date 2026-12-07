#!/usr/bin/env bash
# The differential checks of run.sh through the deep embedding: each case is translated as a
# linked program with each module's IR (`translate --ir`) and run by the IR evaluator
# (Tests/DeepLinked.lean); its log must equal Node's.
# Usage (from lean/): Tests/deep.sh [case…]   Needs target/debug/supercov-lean and a built JsLean.
set -u
here=$(cd "$(dirname "$0")" && pwd)
lean_dir=$(dirname "$here")
bin="$lean_dir/../target/debug/supercov-lean"
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
cases=("$@")
if [ ${#cases[@]} -eq 0 ]; then cases=("$here"/cases/* "$here"/linked/*); fi
native=()
if (cd "$lean_dir" && lake build -q JsLean:shared >/dev/null 2>&1); then
  for f in "$lean_dir/.lake/build/lib/libjslean_JsLean.dylib" "$lean_dir/.lake/build/lib/libjslean_JsLean.so"; do
    [ -f "$f" ] && native=(--load-dynlib="$f")
  done
fi
pass=0; fail=0
for c in "${cases[@]}"; do
  name=$(basename "$c"); stem=${name%.*}
  if [ -d "$c" ]; then root=$c; files=("$c"/*.mjs); entry=main.mjs; main=$c/main.mjs
  else root=$(dirname "$c"); files=("$c"); entry=$name; main=$c; fi
  first=$(head -1 "$main")
  if [[ $first == "// expect: "* ]]; then want=${first#// expect: }
  else want=$(node "$here/node-run.mjs" "$main" 2>&1); fi
  "$bin" translate --link --ir --out "$work/$stem" --root "$root" "${files[@]}" > "$work/$stem.jsonl" 2> "$work/$stem.err"
  if [[ $first != "// expect: "* ]] && grep -q '"ok":false\|"init":false' "$work/$stem.jsonl"; then
    echo "FAIL $name: not translated: $(grep '"ok":false\|"init":false' "$work/$stem.jsonl" | head -3)"; fail=$((fail+1)); continue
  fi
  if grep -q "no IR" "$work/$stem.err"; then
    echo "FAIL $name: no IR: $(grep "no IR" "$work/$stem.err" | head -3)"; fail=$((fail+1)); continue
  fi
  got=$(cd "$lean_dir" && lake env lean "${native[@]}" --run Tests/DeepLinked.lean "$work/$stem/Generated/Program.lean" "$work/$stem/ir" "$entry" 2>&1 | tail -1)
  if [ "$got" == "$want" ]; then pass=$((pass+1)); echo "ok   $name"
  else fail=$((fail+1)); echo "FAIL $name"; echo "  node: $want"; echo "  lean: $got"; fi
done
echo "$pass passed, $fail failed"
[ $fail -eq 0 ]
