#!/usr/bin/env bash
# Synthetic behaviour changes (data/mutations-*.jsonl: one small edit each to a src function the
# theorems reach): does a theorem break, do the Node tests fail, and what does a repair cost?
#   mutations.sh <supergateway clone (node_modules at the pinned commit)> <out dir>
# Each mutation is check-rev.sh against the pinned baseline (independent of the others). Every
# theorem it breaks goes to repair.py with the edit taken as intended (REPAIR_ALL_BROKEN): the
# model gets the pinned test, the failure and the edit's diff.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$1" && pwd)"; out="$(mkdir -p "$2" && cd "$2" && pwd)"
pinned="${SUPERGATEWAY_SHA:-0e25afeeefe4000b2ef99a1b7aa38675464091f4}"
muts="$(ls "$here"/data/mutations-*.jsonl | head -1)"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
"$here/baseline.sh" "$repo" "$work/base"
cp "$work/base/baseline.json" "$out/baseline.json"
# MUT_ONLY="m01 m09": only those
for id in ${MUT_ONLY:-$(python3 -c "import json,sys; print(' '.join(json.loads(l)['id'] for l in open(sys.argv[1]) if l.strip()))" "$muts")}; do
  rm -rf "$work/rev" "$work/state"; mkdir -p "$work/rev"; cp -R "$work/base" "$work/state"
  git -C "$repo" archive "$pinned" src package.json | tar -x -C "$work/rev"
  cp -R "$work/rev/src" "$work/orig-src.$id"
  python3 - "$muts" "$id" "$work/rev" <<'PY'
import json, sys, os
m = next(json.loads(l) for l in open(sys.argv[1]) if l.strip() and json.loads(l)['id'] == sys.argv[2])
p = os.path.join(sys.argv[3], m['file']); s = open(p).read()
assert s.count(m['old']) == 1, m['id']
open(p, 'w').write(s.replace(m['old'], m['new']))
PY
  (cd "$work" && diff -u "orig-src.$id" rev/src > "$work/diff.$id" || true)
  rm -rf "$work/orig-src.$id"
  "$here/check-rev.sh" "$repo" "$work/rev" "$work/state" "$out/$id.json" "$id" || echo "{\"commit\":\"$id\",\"error\":true}" > "$out/$id.json"
  python3 -c "import json,sys; d=json.load(open(sys.argv[1])); print(d['commit'], {k: (round(d[k],1) if isinstance(d.get(k),float) else d.get(k)) for k in ('unaffected','rechecked','broken','broken_where_test_fails','broken_test_passes','test_fails_theorem_holds','error')})" "$out/$id.json"
  REPAIR_ALL_BROKEN=1 REPAIR_SRC_DIR="$work/rev" REPAIR_DIFF="$work/diff.$id" \
    python3 "$here/repair.py" "$repo" "$id" "$out/$id.json" "$out/repairs-$id.jsonl" || echo "repair of $id failed"
done
