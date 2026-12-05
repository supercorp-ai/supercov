#!/usr/bin/env bash
# Translate h11 with supercov-lean-py, build it with Lake, and compare the translation with
# recorded CPython runs of the drivers in h11conform.py.
#
# usage: lean/py/Conform/h11/run.sh <h11 source root (the directory holding h11/)>
set -euo pipefail
H11=$(cd "$1" && pwd)
HERE=$(cd "$(dirname "$0")" && pwd)
PY=$(cd "$HERE/../.." && pwd)
REPO=$(cd "$PY/../.." && pwd)
WORK=$(mktemp -d)
trap 'rm -r -- "$WORK"' EXIT

cargo build --release -q -p supercov-lean-py --manifest-path "$REPO/Cargo.toml"
python3 "$HERE/record.py" "$H11" "$WORK/cases.jsonl"
"$REPO/target/release/supercov-lean-py" translate --out "$PY" --root "$H11" --root "$HERE" \
  "$H11"/h11/*.py "$HERE/h11conform.py" > "$WORK/translate.jsonl"
echo "functions translated: $(grep -c '"ok":true' "$WORK/translate.jsonl")," \
  "refused: $(grep -c '"ok":false' "$WORK/translate.jsonl" || true)"
(cd "$PY" && lake build conform-h11)
"$PY/.lake/build/bin/conform-h11" "$WORK/cases.jsonl"
