#!/usr/bin/env bash
# What one supergateway commit costs in proof work: the theorems (one per pinned pure test,
# SgTests/data/routes-*.jsonl) against the commit's src/, compared with its first parent's.
#   history.sh <supergateway clone (full history; node_modules installed at the pinned commit)> <commit> <out.json>
# Steps, each timed:
#   1. fingerprints of both revisions (translator only); a theorem none of whose dependencies
#      (deps.mjs) changed is unaffected and costs nothing more;
#   2. otherwise the parent is built and screened, for each theorem's dependencies there;
#   3. the commit is built and screened; each affected theorem is re-checked by the kernel
#      (`#sg_kernel`) if its run still passes, else it is broken;
#   4. Node runs the pinned test files and the commit's own ones, for the same tests: whether the
#      tests break where the theorems break, and whether the commit's tests accept the change.
# Pinned test files throughout (SG_TESTS_FROM), so a theorem is the same statement at every commit.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
lean="$(cd "$here/.." && pwd)"
repo="$(cd "$1" && pwd)"; c="$(git -C "$repo" rev-parse "$2")"; out="$3"
routes="$(ls "$here"/data/routes-*.jsonl | head -1)"
p="$(git -C "$repo" rev-parse "$c^")"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
files=$(python3 -c "import json,sys; print(' '.join(sorted({r['file'] for r in map(json.loads, open(sys.argv[1])) if r['route'] != 'not'})))" "$routes")
now() { python3 -c 'import time; print(time.time())'; }
stage() { # <rev> <dir>
  mkdir -p "$2"; git -C "$repo" archive "$1" src package.json | tar -x -C "$2"
  ln -s "$repo/node_modules" "$2/node_modules"
}
stage "$p" "$work/p"; stage "$c" "$work/c"
t0=$(now)
SG_HASHES_ONLY=1 SG_TESTS_FROM="$repo" "$here/gen.sh" "$work/p" $files > "$work/gen-p.jsonl" 2>/dev/null
SG_HASHES_ONLY=1 SG_TESTS_FROM="$repo" "$here/gen.sh" "$work/c" $files > "$work/gen-c.jsonl" 2>/dev/null
t1=$(now)
same=$(python3 - "$work/gen-p.jsonl" "$work/gen-c.jsonl" <<'PY'
import json, sys
m = lambda f: {r['module']: (r['init_shape_hash'], sorted(r['fid_hashes'])) for r in map(json.loads, open(f)) if 'module' in r}
print('yes' if m(sys.argv[1]) == m(sys.argv[2]) else 'no')
PY
)
build_screen() { # <dir> <screen out>: translate (writes SgGen), build, screen every pinned test
  SG_TESTS_FROM="$repo" "$here/gen.sh" "$1" $files > "$1.gen.jsonl" 2>/dev/null
  (cd "$lean" && lake build sg-screen SgTheorems.KTime > "$1.build.txt" 2>&1)
  (cd "$lean" && SG_SKIP="${SG_SKIP:-}" timeout 1800 .lake/build/bin/sg-screen $files > "$2")
}
tp=0; tc=0; tk=0
: > "$work/affected.jsonl"; : > "$work/kernel.jsonl"; : > "$work/screen-c.jsonl"
if [ "$same" = no ]; then
  a=$(now); build_screen "$work/p" "$work/screen-p.jsonl"; b=$(now); tp=$(python3 -c "print($b-$a)")
  node "$here/deps.mjs" record "$work/p.gen.jsonl" "$work/screen-p.jsonl" "$routes" > "$work/deps-p.jsonl"
  node "$here/deps.mjs" affected "$work/deps-p.jsonl" "$work/gen-c.jsonl" > "$work/affected.jsonl"
  if grep -q '"affected":true' "$work/affected.jsonl"; then
    a=$(now); build_screen "$work/c" "$work/screen-c.jsonl"; b=$(now); tc=$(python3 -c "print($b-$a)")
    # the affected theorems whose run still passes, re-checked by the kernel
    python3 - "$work/affected.jsonl" "$work/screen-c.jsonl" > "$work/recheck.jsonl" <<'PY'
import json, sys
aff = {(r['file'], r['i']) for r in map(json.loads, open(sys.argv[1])) if r['affected']}
for r in map(json.loads, open(sys.argv[2])):
    if (r['file'], r.get('i')) in aff and r.get('outcome') == 'pass': print(json.dumps(r))
PY
    if [ -s "$work/recheck.jsonl" ]; then
      a=$(now); "$here/kernel.sh" "$work/recheck.jsonl" "$work/kernel.jsonl" "${SG_KERNEL_LIMIT:-600}" "${SG_JOBS:-4}"; b=$(now)
      tk=$(python3 -c "print($b-$a)")
    fi
  fi
fi
# Node: the pinned tests against the commit, and the commit's own tests
node_run() { # <dir> <tests from> <log>
  rm -rf "$1/tests"; mkdir -p "$1/tests"
  [ -d "$2/tests/helpers" ] && cp -R "$2/tests/helpers" "$1/tests/helpers"
  for t in $files; do [ -f "$2/$t" ] && cp "$2/$t" "$1/$t"; done
  cp "$repo/tsconfig.json" "$1/" 2>/dev/null || true
  local have=""; for t in $files; do [ -f "$1/$t" ] && have="$have $t"; done
  (cd "$1" && SG_CLASSIFY_LOG="$3" NODE_OPTIONS="--import $here/classify/preload.mjs" \
     timeout 1800 node --import tsx --test --test-concurrency=1 --test-timeout=120000 --experimental-test-module-mocks --test-reporter=dot $have > /dev/null 2>&1 || true)
}
node_run "$work/c" "$repo" "$work/node-pinned.jsonl"
mkdir -p "$work/own"; git -C "$repo" archive "$c" tests | tar -x -C "$work/own" 2>/dev/null || true
node_run "$work/c" "$work/own" "$work/node-own.jsonl"
python3 - "$c" "$p" "$same" "$t0" "$t1" "$tp" "$tc" "$tk" "$routes" "$work" > "$out" <<'PY'
import json, sys, os
c, p, same, t0, t1, tp, tc, tk, routes, w = sys.argv[1:]
def rows(f):
    try: return [json.loads(l) for l in open(f) if l.strip()]
    except FileNotFoundError: return []
thms = [r for r in rows(routes) if r['route'] != 'not']
aff = {(r['file'], r['i']): r['why'] for r in rows(f'{w}/affected.jsonl') if r['affected']}
screen = {(r['file'], r.get('i')): r for r in rows(f'{w}/screen-c.jsonl')}
kern = {(r['file'], r['i']): r for r in rows(f'{w}/kernel.jsonl')}
def node(f):
    d = {}
    for r in rows(f.replace('.jsonl', '.done.jsonl')): d[(r['file'], r['test'], r['n'])] = r
    return d
pinned, own = node(f'{w}/node-pinned.jsonl'), node(f'{w}/node-own.jsonl')
per = []
for t in thms:
    k = (t['file'], t['i']); nk = (t['file'], t['test'], t['n'])
    r = {'file': t['file'], 'i': t['i'], 'test': t['test'], 'n': t['n']}
    if k not in aff: r['state'] = 'unaffected'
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
print(json.dumps({
  'commit': c, 'parent': p, 'fingerprints_same': same == 'yes',
  'hash_s': float(t1) - float(t0), 'build_parent_s': float(tp), 'build_commit_s': float(tc), 'kernel_s': float(tk),
  'kernel_theorem_s': sum((r.get('kernel_ms') or 0) for r in per) / 1000,
  'theorems': len(per), 'unaffected': count('unaffected'), 'rechecked': count('rechecked'), 'broken': count('broken'),
  'kernel_failed': sum(1 for r in per if r['state'].startswith('kernel ')),
  'node_s': sum((r['node_pinned_ms'] or 0) for r in per) / 1000,
  'broken_where_test_fails': sum(1 for r in per if r['state'] == 'broken' and r['node_pinned'] is False),
  'broken_test_passes': sum(1 for r in per if r['state'] == 'broken' and r['node_pinned'] is True),
  'test_fails_theorem_holds': sum(1 for r in per if r['state'] != 'broken' and r['node_pinned'] is False),
  'broken_own_test_accepts': sum(1 for r in per if r['state'] == 'broken' and r['node_own'] is True),
  'tests': per}))
PY
