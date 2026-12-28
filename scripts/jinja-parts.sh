set -e
sc=$1; export SUPERCOV_TELEMETRY=0
git clone -q --depth 1 -b 3.1.4 https://github.com/pallets/jinja j && cd j
python -m venv .venv && .venv/bin/pip install -q -e . pytest==8.3.3 trio slipcover==1.1.0
echo '.supercov/' >> .git/info/exclude
t='.venv/bin/python -m pytest -q -p no:cacheprovider'
slip=".venv/bin/python -m slipcover --branch --json --out s.json --source src/jinja2 -m pytest -q -p no:cacheprovider -W ignore::pytest.PytestAssertRewriteWarning"
ms() { local a b; a=$(date +%s%N); "$@" > /tmp/out 2>&1 || { tail -20 /tmp/out; }; b=$(date +%s%N); echo $(( (b-a)/1000000 )); }
declare -A all
run() { local n=$1; shift; all[$n]="${all[$n]} $(ms "$@")"; }
$sc -- $t > /dev/null 2>&1; $slip >/dev/null 2>&1; $t > /dev/null
for i in 0 1 2 3 4 5 6 7 8; do
  run plain $t
  run slipcover $slip
  run default $sc -- $t
  run lines $sc --metric lines -- $t
  run lines-branches $sc --metric lines --metric branches -- $t
  run no-mutants env SUPERCOV_MUTANTS=0 $sc -- $t
done
for n in "${!all[@]}"; do echo "$n: $(printf '%s\n' ${all[$n]} | sort -n | sed -n 5p) ms of ${all[$n]}"; done
p='.venv/bin/python -m cProfile -o /tmp/prof -m pytest -q -p no:cacheprovider'
$sc -- $p > /tmp/out 2>&1 || tail /tmp/out
.venv/bin/python - <<'PY'
import pstats
s=pstats.Stats('/tmp/prof')
rows=[(v[2],v[3],v[1],k) for k,v in s.stats.items()]
print('total', sum(r[0] for r in rows))
for t,c,n,k in sorted(rows,key=lambda r:-r[0])[:30]: print(f'{t:.3f} {c:.3f} {n:>8} {k[0][-45:]}:{k[1]} {k[2]}')
print('--- ours')
for t,c,n,k in sorted((r for r in rows if 'supercov' in r[3][0]),key=lambda r:-r[0])[:40]: print(f'{t:.3f} {c:.3f} {n:>8} {k[0][-30:]}:{k[1]} {k[2]}')
PY
