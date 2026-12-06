#!/usr/bin/env bash
# The theorems carried along supergateway's history, one commit after another, as a CI loop would:
#   history-seq.sh <supergateway clone (node_modules at the pinned commit)> <commits.txt> <out dir>
# The pinned commit is checked once (the baseline: every theorem's dependencies); then each commit
# is check-rev.sh against the state the previous commit left, so a theorem is re-checked only when
# something its run reached changed since it was last checked. Broken theorems whose new behaviour
# the commit's own tests accept go to repair.py.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
lean="$(cd "$here/.." && pwd)"
repo="$(cd "$1" && pwd)"; commits="$2"; out="$(mkdir -p "$3" && cd "$3" && pwd)"
routes="$(ls "$here"/data/routes-*.jsonl | head -1)"
pinned="${SUPERGATEWAY_SHA:-0e25afeeefe4000b2ef99a1b7aa38675464091f4}"
state="$out/state"; mkdir -p "$state"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
files=$(python3 -c "import json,sys; print(' '.join(sorted({r['file'] for r in map(json.loads, open(sys.argv[1])) if r['route'] != 'not'})))" "$routes")
stage() { rm -rf "$2"; mkdir -p "$2"; git -C "$repo" archive "$1" src package.json tests | tar -x -C "$2"; }
"$here/baseline.sh" "$repo" "$state"
cp "$state/baseline.json" "$out/baseline.json"
for c in $(cat "$commits"); do
  stage "$c" "$work/rev"
  "$here/check-rev.sh" "$repo" "$work/rev" "$state" "$out/$c.json" "$c" || echo "{\"commit\":\"$c\",\"error\":true}" > "$out/$c.json"
  python3 -c "import json,sys; d=json.load(open(sys.argv[1])); print(d['commit'][:7], {k: (round(d[k],1) if isinstance(d.get(k),float) else d.get(k)) for k in ('unaffected','rechecked','broken','hash_s','gen_s','build_s','screen_s','kernel_s','node_wall_s','error')})" "$out/$c.json"
  python3 "$here/repair.py" "$repo" "$c" "$out/$c.json" "$out/repairs-$c.jsonl" || echo "repair of $c failed"
done
