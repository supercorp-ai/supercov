#!/usr/bin/env bash
# Differential checks: each case in Tests/cases runs in Node and, translated, in Lean; the logs
# (values and promise ordering) must be equal. A case whose first line is `// expect: <json>`
# is compared with that instead of Node (TypeScript-only syntax Node cannot strip).
# A directory under Tests/linked is a program: its modules are translated with `--link` and
# `main` of its main.mjs runs with the program linked (imports bound across modules).
# A directory under Tests/platform is a small node:test project: TestRuns runs each of its test
# files in Node and, with the platform shims (lean/shims), in Lean; every test must agree.
# Usage (from lean/): Tests/run.sh [case…]   Needs target/debug/supercov-lean and a built JsLean.
set -u
here=$(cd "$(dirname "$0")" && pwd)
lean_dir=$(dirname "$here")
bin="$lean_dir/../target/debug/supercov-lean"
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
cases=("$@")
if [ ${#cases[@]} -eq 0 ]; then cases=("$here"/cases/* "$here"/linked/* "$here"/platform/*); fi
pass=0; fail=0
for c in "${cases[@]}"; do
  name=$(basename "$c"); stem=${name%.*}
  if [ "$(basename "$(dirname "$c")")" = platform ]; then
    for t in "$c"/*.test.mjs; do
      r=$(cd "$lean_dir" && DEEP=1 TestRuns/run.sh "$c" "$(basename "$t")" 2>/dev/null | grep '^{')
      if echo "$r" | python3 -c 'import json,sys; r=json.loads(sys.stdin.read()); sys.exit(0 if r["node_tests"] > 0 and r["agree"] == r["node_tests"] else 1)' 2>/dev/null
      then pass=$((pass+1)); echo "ok   $name/$(basename "$t")"
      else fail=$((fail+1)); echo "FAIL $name/$(basename "$t")"; echo "  $(echo "$r" | cut -c1-600)"; fi
    done
    continue
  fi
  if [ -d "$c" ]; then
    want=$(node "$here/node-run.mjs" "$c/main.mjs" 2>&1)
    "$bin" translate --link --out "$work/$stem" --root "$c" "$c"/*.mjs > "$work/$stem.jsonl"
    if grep -q '"ok":false\|"init":false' "$work/$stem.jsonl"; then
      echo "FAIL $name: not translated: $(grep '"ok":false\|"init":false' "$work/$stem.jsonl" | head -3)"; fail=$((fail+1)); continue
    fi
    { echo "import JsLean"
      for f in "$work/$stem"/Generated/M_*.lean "$work/$stem/Generated/Program.lean"; do grep -v '^import ' "$f"; done
      sed "s/TESTMOD/Program/g" "$here/Linked.lean.in"; } > "$work/$stem.lean"
    got=$(cd "$lean_dir" && lake env lean --run "$work/$stem.lean" 2>&1 | tail -1)
    if [ "$got" == "$want" ]; then pass=$((pass+1)); echo "ok   $name"
    else fail=$((fail+1)); echo "FAIL $name"; echo "  node: $want"; echo "  lean: $got"; fi
    continue
  fi
  first=$(head -1 "$c")
  if [[ $first == "// expect: "* ]]; then want=${first#// expect: }
  else want=$(node "$here/node-run.mjs" "$c" 2>&1); fi
  mod="M_$(echo "$stem" | tr -c 'A-Za-z0-9\n' '_')"
  "$bin" translate --out "$work/$stem" --root "$(dirname "$c")" "$c" > "$work/$stem.jsonl"
  # A case with an expected output may hold refused functions (it checks what they do).
  if [[ $first != "// expect: "* ]] && grep -q '"ok":false\|"init":false' "$work/$stem.jsonl"; then
    echo "FAIL $name: not translated: $(grep '"ok":false\|"init":false' "$work/$stem.jsonl" | head -3)"; fail=$((fail+1)); continue
  fi
  { cat "$work/$stem/Generated/$mod.lean"; sed "s/TESTMOD/$mod/g" "$here/Main.lean.in"; } > "$work/$stem.lean"
  got=$(cd "$lean_dir" && lake env lean --run "$work/$stem.lean" 2>&1 | tail -1)
  if [ "$got" == "$want" ]; then pass=$((pass+1)); echo "ok   $name"
  else fail=$((fail+1)); echo "FAIL $name"; echo "  node: $want"; echo "  lean: $got"; fi
done
echo "$pass passed, $fail failed"
[ $fail -eq 0 ]
