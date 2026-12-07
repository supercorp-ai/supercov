#!/usr/bin/env bash
# Translate supergateway's src/ with the given test files (and tests/helpers/), each test file
# linked as its own program, as the Lean library SgGen (lean/SgGen/, lean/SgGen.lean; not committed).
#   gen.sh <supergateway checkout> <test file>…      (test files relative to the checkout)
# A test file's `node:test` and `node:assert/strict` become the shims in shim/, translated too.
# Prints the translator's report (one JSON line per function / module, and per module of the
# linked program its function-id base and fingerprints), each with the test file it was linked
# for (`program`), on stdout.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
lean="$(cd "$here/.." && pwd)"
repo="$(cd "$1" && pwd)"; shift
tr="${SUPERCOV_LEAN:-$lean/../target/release/supercov-lean}"
stage="$(mktemp -d)"; out="$(mktemp -d)"; gen="$(mktemp -d)"
trap 'rm -rf "$stage" "$out" "$gen"' EXIT
mkdir -p "$stage/tests/__sg"
cp -R "$repo/src" "$stage/src"
[ -d "$repo/tests/helpers" ] && cp -R "$repo/tests/helpers" "$stage/tests/helpers"
cp "$here/shim/test.ts" "$here/shim/assert.ts" "$stage/tests/__sg/"
# test files (and tests/helpers) from another checkout: the pinned tests against later sources
tests_from="${SG_TESTS_FROM:-$repo}"
[ -d "$tests_from/tests/helpers" ] && rm -rf "$stage/tests/helpers" && cp -R "$tests_from/tests/helpers" "$stage/tests/helpers"
for t in "$@"; do
  sed -e "s#from 'node:test'#from './__sg/test.js'#" \
      -e "s#from 'node:assert/strict'#from './__sg/assert.js'#" \
      -e "s#from 'node:assert'#from './__sg/assert.js'#" "$tests_from/$t" > "$stage/$t"
done
# npm packages translated with the program (pure JavaScript the tests reach)
python3 "$here/vendor.py" "$repo" "$stage" jsonc-parser:lib/esm:main.js
# Each test file is linked with only the modules it reaches (relative imports, static and dynamic),
# as its own program: SgGen/P_<test module>.lean, namespace SgGen.P_<test module>, ending in
# `prog : JsLean.Sg.Prog`. A module's generated Lean does not depend on what it is linked with,
# so the modules (SgGen/M_*.lean) are shared and only the programs differ; a change to a module
# rebuilds only the programs (and theorems) that reach it. The report's lines carry `program`.
mangle() { printf '%s' "${1%.ts}" | sed 's/[^A-Za-z0-9]/_/g'; }
for t in "$@"; do
  m="$(mangle "$t")"
  node "$here/closure.mjs" --all "$stage" "$t" > "$gen/$m.files"
  rm -rf "$out"; mkdir -p "$out"
  (cd "$stage" && "$tr" translate --link --out "$out" --root "$stage" $(sed "s#^#$stage/#" "$gen/$m.files")) |
    python3 -c 'import json,sys
for l in sys.stdin:
    l = l.strip()
    if not l: continue
    try: r = json.loads(l)
    except ValueError: print(l); continue
    r["program"] = sys.argv[1]; print(json.dumps(r))' "$t"
  mkdir -p "$gen/M" "$gen/P"
  cp "$out"/Generated/M_*.lean "$gen/M/"
  cp "$out/Generated/Program.lean" "$gen/P/P_$m.lean"
done
# SG_HASHES_ONLY=1: only the report (fingerprints for deps.mjs); SgGen stays as it is
[ -n "${SG_HASHES_ONLY:-}" ] && exit 0
rm -rf "$lean/SgGen" "$lean/SgGen.lean"
mkdir -p "$lean/SgGen"
for f in "$gen"/M/*.lean; do
  # test modules are long single bodies: give the compiler room
  sed -e 's/^import Generated\./import SgGen./' \
      -e 's/^set_option maxRecDepth 4096$/set_option maxRecDepth 4096\nset_option maxHeartbeats 4000000/' "$f" > "$lean/SgGen/$(basename "$f")"
done
{ echo "import SgTheorems.Prog"
  for t in "$@"; do echo "import SgGen.P_$(mangle "$t")"; done
  echo; echo "/-- Each test file's program, by path (for the screen). -/"
  echo "def SgGen.programs : List (String × JsLean.Sg.Prog) := ["
  sep=""; for t in "$@"; do printf '%s  ("%s", SgGen.P_%s.prog)\n' "$sep" "$t" "$(mangle "$t")"; sep=","; done
  echo "]"; } > "$lean/SgGen.lean"
for t in "$@"; do
  m="$(mangle "$t")"
  sed -e 's/^import Generated\./import SgGen./' -e 's/^import JsLean$/import JsLean\nimport SgTheorems.Prog/' \
      -e "s/^namespace Program$/namespace SgGen.P_$m/" \
      -e "s/^end Program$/def prog : JsLean.Sg.Prog := ⟨progDispatch, moduleIndex, evaluate, exportTable⟩\n\nend SgGen.P_$m/" \
      "$gen/P/P_$m.lean" > "$lean/SgGen/P_$m.lean"
done
