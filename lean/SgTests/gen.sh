#!/usr/bin/env bash
# Translate supergateway's src/ with the given test files (and tests/helpers/) into one linked
# program, as the Lean library SgGen (lean/SgGen/, lean/SgGen.lean; not committed).
#   gen.sh <supergateway checkout> <test file>…      (test files relative to the checkout)
# A test file's `node:test` and `node:assert/strict` become the shims in shim/, translated too.
# Prints the translator's report (one JSON line per function / module, and per module of the
# linked program its function-id base and fingerprints) on stdout.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
lean="$(cd "$here/.." && pwd)"
repo="$(cd "$1" && pwd)"; shift
tr="${SUPERCOV_LEAN:-$lean/../target/release/supercov-lean}"
stage="$(mktemp -d)"; out="$(mktemp -d)"
trap 'rm -rf "$stage" "$out"' EXIT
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
files=$(cd "$stage" && find src tests/helpers tests/__sg vendor -name '*.ts' | sort; printf '%s\n' "$@")
(cd "$stage" && "$tr" translate --link --out "$out" --root "$stage" $(for f in $files; do echo "$stage/$f"; done))
# SG_HASHES_ONLY=1: only the report (fingerprints for deps.mjs); SgGen stays as it is
[ -n "${SG_HASHES_ONLY:-}" ] && exit 0
rm -rf "$lean/SgGen" "$lean/SgGen.lean"
mkdir -p "$lean/SgGen"
for f in "$out"/Generated/*.lean; do
  # test modules are long single bodies: give the compiler room
  sed -e 's/^import Generated\./import SgGen./' \
      -e 's/^set_option maxRecDepth 4096$/set_option maxRecDepth 4096\nset_option maxHeartbeats 4000000/' "$f" > "$lean/SgGen/$(basename "$f")"
done
sed -e 's/^import Generated\./import SgGen./' "$out/Generated.lean" > "$lean/SgGen.lean"
