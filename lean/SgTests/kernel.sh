#!/usr/bin/env bash
# For each test the screen passes, whether the kernel decides its theorem, and in how long:
#   kernel.sh <screen.jsonl> <out.jsonl> [timeout seconds] [jobs]
# One `lean` process per test (the kernel cannot be interrupted), `jobs` at a time.
# SG_SPEED=1: `#sg_speed` instead (SgTheorems/Speed.lean: the kernel's evaluation, the kernel's
# check of the stored proof, native_decide and the compiled run, each timed).
set -euo pipefail
lean="$(cd "$(dirname "$0")/.." && pwd)"
screen="$1"; out="$2"; limit="${3:-600}"; jobs="${4:-6}"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
python3 - "$screen" "$work" "${SG_SPEED:-}" <<'PY'
import json, sys
mod, cmd = ('Speed', 'sg_speed') if sys.argv[3] else ('KTime', 'sg_kernel')
rows = [json.loads(l) for l in open(sys.argv[1])]
k = 0
for r in rows:
    if r.get('outcome') != 'pass' or 'i' not in r: continue
    open(f"{sys.argv[2]}/t{k}.lean", 'w').write(
        f'import SgTheorems.{mod}\nset_option maxRecDepth 100000\n#{cmd} {json.dumps(r["file"])} {r["i"]}\n')
    open(f"{sys.argv[2]}/t{k}.id", 'w').write(json.dumps({'file': r['file'], 'i': r['i']}))
    k += 1
PY
cd "$lean"
export SG_LIMIT="$limit"
ls "$work"/*.lean | xargs -P "$jobs" -n 1 "$lean/SgTests/kernel-one.sh" > "$out"
