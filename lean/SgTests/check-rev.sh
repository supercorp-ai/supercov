#!/usr/bin/env bash
# One revision of supergateway's src/ against the theorems, incrementally:
#   check-rev.sh <supergateway clone> <src dir (has src/, package.json)> <state dir> <out.json> [label]
# The state dir holds deps.jsonl: per theorem, the fingerprints of what its run reached when it was
# last checked (deps.mjs record). Steps, each timed:
#   1. fingerprints of this revision (translator only). A theorem none of whose dependencies changed
#      is unaffected: 0 s more.
#   2. otherwise: translate (SgGen; lake rebuilds only modules whose generated text changed), build,
#      screen only the test files with an affected theorem, kernel-check the affected theorems whose
#      run still passes, and record their new dependencies in the state. A theorem whose run no
#      longer passes is broken: it leaves the state (in practice it is repaired or retired).
#   3. Node runs the pinned test files and the revision's own tests (when the src dir has tests/).
# Pinned test files throughout (SG_TESTS_FROM=<clone> at SUPERGATEWAY_SHA).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
lean="$(cd "$here/.." && pwd)"
repo="$(cd "$1" && pwd)"; dir="$(cd "$2" && pwd)"; state="$(cd "$3" && pwd)"; out="$4"; label="${5:-}"
routes="$(ls "$here"/data/routes-*.jsonl | head -1)"
pinned="${SUPERGATEWAY_SHA:-0e25afeeefe4000b2ef99a1b7aa38675464091f4}"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
now() { python3 -c 'import time; print(time.time())'; }
# the pinned tests, as the theorems state them
mkdir -p "$work/pinned"; git -C "$repo" archive "$pinned" tests | tar -x -C "$work/pinned"
export SG_TESTS_FROM="$work/pinned"
t0=$(now)
SG_HASHES_ONLY=1 "$here/gen.sh" "$dir" $(python3 -c "import json,sys; print(' '.join(sorted({r['file'] for r in map(json.loads, open(sys.argv[1])) if r['route'] != 'not'})))" "$routes") > "$work/gen.jsonl" 2>/dev/null
t1=$(now)
node "$here/deps.mjs" affected "$state/deps.jsonl" "$work/gen.jsonl" > "$work/affected.jsonl"
afiles=$(python3 -c "import json,sys; print(' '.join(sorted({r['file'] for r in map(json.loads, open(sys.argv[1])) if r['affected']})))" "$work/affected.jsonl")
tg=0; tb=0; ts=0; tk=0
: > "$work/screen.jsonl"; : > "$work/kernel.jsonl"
if [ -n "$afiles" ]; then
  allfiles=$(python3 -c "import json,sys; print(' '.join(sorted({r['file'] for r in map(json.loads, open(sys.argv[1])) if r['route'] != 'not'})))" "$routes")
  a=$(now); "$here/gen.sh" "$dir" $allfiles > "$work/gen-full.jsonl" 2>/dev/null; b=$(now); tg=$(python3 -c "print($b-$a)")
  a=$(now); (cd "$lean" && lake build sg-screen SgTheorems.KTime > "$work/build.txt" 2>&1); b=$(now); tb=$(python3 -c "print($b-$a)")
  a=$(now); (cd "$lean" && SG_SKIP="${SG_SKIP:-}" timeout 1800 .lake/build/bin/sg-screen $afiles > "$work/screen.jsonl"); b=$(now); ts=$(python3 -c "print($b-$a)")
  python3 - "$work/affected.jsonl" "$work/screen.jsonl" > "$work/recheck.jsonl" <<'PY'
import json, sys
aff = {(r['file'], r['i']) for r in map(json.loads, open(sys.argv[1])) if r['affected']}
for r in map(json.loads, open(sys.argv[2])):
    if (r['file'], r.get('i')) in aff and r.get('outcome') == 'pass': print(json.dumps(r))
PY
  if [ -s "$work/recheck.jsonl" ]; then
    a=$(now); "$here/kernel.sh" "$work/recheck.jsonl" "$work/kernel.jsonl" "${SG_KERNEL_LIMIT:-600}" "${SG_JOBS:-1}"; b=$(now)
    tk=$(python3 -c "print($b-$a)")
  fi
  # new dependencies for the re-checked theorems; broken ones leave the state
  node "$here/deps.mjs" record "$work/gen-full.jsonl" "$work/screen.jsonl" "$routes" > "$work/deps-new.jsonl"
  python3 - "$state/deps.jsonl" "$work/deps-new.jsonl" "$work/affected.jsonl" "$work/kernel.jsonl" <<'PY'
import json, sys
old = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
new = {}
for l in open(sys.argv[2]):
    if l.strip(): r = json.loads(l); new[(r['file'], r['i'])] = r
aff = {(r['file'], r['i']) for r in map(json.loads, open(sys.argv[3])) if r['affected']}
ok = {(r['file'], r['i']) for r in map(json.loads, open(sys.argv[4])) if r.get('kernel') == 'true'}
with open(sys.argv[1], 'w') as f:
    for d in old:
        k = (d['file'], d['i'])
        if k not in aff: f.write(json.dumps(d) + '\n')
        elif k in ok and k in new: f.write(json.dumps(new[k]) + '\n')
PY
fi
# Node: the pinned tests against this revision, and the revision's own tests
files=$(python3 -c "import json,sys; print(' '.join(sorted({r['file'] for r in map(json.loads, open(sys.argv[1])) if r['route'] != 'not'})))" "$routes")
node_run() { # <tests from> <log>
  local d="$work/node"; rm -rf "$d"; mkdir -p "$d/tests"
  cp -R "$dir/src" "$d/src"; cp "$dir/package.json" "$d/"; ln -s "$repo/node_modules" "$d/node_modules"
  cp "$repo/tsconfig.json" "$d/" 2>/dev/null || true
  [ -d "$1/tests/helpers" ] && cp -R "$1/tests/helpers" "$d/tests/helpers"
  local have=""; for t in $files; do [ -f "$1/$t" ] && cp "$1/$t" "$d/$t" && have="$have $t"; done
  [ -z "$have" ] && return 0
  (cd "$d" && SG_CLASSIFY_LOG="$2" NODE_OPTIONS="--import $here/classify/preload.mjs" \
     timeout 1800 node --import tsx --test --test-concurrency=1 --test-timeout=120000 --experimental-test-module-mocks --test-reporter=dot $have > /dev/null 2>&1 || true)
}
a=$(now); node_run "$work/pinned" "$work/node-pinned.jsonl"; b=$(now); tn=$(python3 -c "print($b-$a)")
[ -d "$dir/tests" ] && node_run "$dir" "$work/node-own.jsonl"
python3 - "$label" "$t0" "$t1" "$tg" "$tb" "$ts" "$tk" "$tn" "$routes" "$work" "$state/deps.jsonl" > "$out" <<'PY'
import json, sys
label, t0, t1, tg, tb, ts, tk, tn, routes, w, depsf = sys.argv[1:]
def rows(f):
    try: return [json.loads(l) for l in open(f) if l.strip()]
    except FileNotFoundError: return []
thms = [r for r in rows(routes) if r['route'] != 'not']
aff = {(r['file'], r['i']): r['why'] for r in rows(f'{w}/affected.jsonl') if r['affected']}
tracked = {(r['file'], r['i']) for r in rows(f'{w}/affected.jsonl')}
screen = {(r['file'], r.get('i')): r for r in rows(f'{w}/screen.jsonl')}
kern = {(r['file'], r['i']): r for r in rows(f'{w}/kernel.jsonl')}
node = lambda f: {(r['file'], r['test'], r['n']): r for r in rows(f.replace('.jsonl', '.done.jsonl'))}
pinned, own = node(f'{w}/node-pinned.jsonl'), node(f'{w}/node-own.jsonl')
per = []
for t in thms:
    k = (t['file'], t['i']); nk = (t['file'], t['test'], t['n'])
    r = {'file': t['file'], 'i': t['i'], 'test': t['test'], 'n': t['n']}
    if k not in tracked: r['state'] = 'retired'
    elif k not in aff: r['state'] = 'unaffected'
    else:
        r['why'] = aff[k]
        s = screen.get(k, {})
        if s.get('outcome') != 'pass': r['state'] = 'broken'; r['outcome'] = s.get('outcome')
        else:
            kr = kern.get(k, {})
            r['state'] = 'rechecked' if kr.get('kernel') == 'true' else 'kernel ' + str(kr.get('kernel'))
            r['kernel_ms'] = kr.get('ms')
    r['node_pinned'] = pinned.get(nk, {}).get('ok'); r['node_pinned_ms'] = pinned.get(nk, {}).get('ms')
    r['node_own'] = own.get(nk, {}).get('ok')
    per.append(r)
count = lambda s: sum(1 for r in per if r['state'] == s)
live = [r for r in per if r['state'] != 'retired']
print(json.dumps({
  'commit': label, 'incremental': True,
  'hash_s': float(t1) - float(t0), 'gen_s': float(tg), 'build_s': float(tb), 'screen_s': float(ts), 'kernel_s': float(tk),
  'build_parent_s': 0.0, 'build_commit_s': float(tg) + float(tb) + float(ts),
  'kernel_theorem_s': sum((r.get('kernel_ms') or 0) for r in per) / 1000,
  'theorems': len(live), 'retired': count('retired'),
  'unaffected': count('unaffected'), 'rechecked': count('rechecked'), 'broken': count('broken'),
  'kernel_failed': sum(1 for r in per if r['state'].startswith('kernel ')),
  'node_s': sum((r['node_pinned_ms'] or 0) for r in live) / 1000, 'node_wall_s': float(tn),
  'broken_where_test_fails': sum(1 for r in per if r['state'] == 'broken' and r['node_pinned'] is False),
  'broken_test_passes': sum(1 for r in per if r['state'] == 'broken' and r['node_pinned'] is True),
  'test_fails_theorem_holds': sum(1 for r in live if r['state'] != 'broken' and r['node_pinned'] is False),
  'broken_own_test_accepts': sum(1 for r in per if r['state'] == 'broken' and r['node_own'] is True),
  'tests': per}))
PY
