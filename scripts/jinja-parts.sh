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
  run no-detector env SUPERCOV_PYTHON_STUB=detector $sc -- $t
  run no-harvest env SUPERCOV_PYTHON_STUB=harvest $sc -- $t
  run lines $sc --metric lines -- $t
done
for n in "${!all[@]}"; do echo "$n: $(printf '%s\n' ${all[$n]} | sort -n | sed -n 5p) ms of ${all[$n]}"; done
SUPERCOV_PYTHON_TIMING=1 $sc -- $t 2>&1 | grep -v passed | tail -8
sudo sysctl -q kernel.perf_event_paranoid=-1 kernel.kptr_restrict=0
sudo apt-get install -y -qq linux-tools-common linux-tools-$(uname -r) > /dev/null 2>&1 || true
perf record -q -F 2000 -g -o /tmp/p.plain -- $t > /dev/null 2>&1 || echo "no perf"
$sc -- perf record -q -F 2000 -g -o /tmp/p.sc -- $t > /dev/null 2>&1 || true
perf record -q -F 2000 -g -o /tmp/p.slip -- $slip > /dev/null 2>&1 || true
for x in plain sc slip; do echo "--- perf $x"; perf report -i /tmp/p.$x --no-children -g none --percent-limit 0.4 -F sample,overhead,symbol 2>/dev/null | grep -v '^#' | grep . | head -45; done
