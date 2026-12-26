#!/usr/bin/env bash
# The mutation prototype on one project: coverage run, compile the mutants,
# judge them. Each step is timed; the total is what a user would wait for.
set -euxo pipefail
name=$1
here=$(cd "$(dirname "$0")" && pwd)
out=$PWD/out
work=$HOME/work/$name
ask() { python3 -c "import sys; sys.path.insert(0, '$here'); import projects; print(projects.PROJECTS['$name'].get('$1', ''))"; }
source=$(ask source) major=$(ask phpunit) filter=$(ask filter)
export INFECTION=$HOME/tools/infection
case $name in math*) export CALCULATOR=Native ;; esac
timed() { /usr/bin/time -a -f "$1 %e s wall, %U user, %M KB" -o "$out/times.txt" "${@:2}"; }

copy=$HOME/copy/$name
fresh() { rm -rf "$copy" && mkdir -p "$HOME/copy" && cp -al "$work" "$copy"; }
mkdir -p "$out/ours" "$out/judge" "$HOME/ini/ours" "$HOME/ini/mutants"
echo "auto_prepend_file=$here/proto/runtime.php" > "$HOME/ini/ours/90.ini"
echo "auto_prepend_file=$here/proto/mutant_runtime.php" > "$HOME/ini/mutants/90.ini"
extension() { [ "$major" = 9 ] && echo "--extensions $1" || echo "--extension $1"; }

fresh
PHP_PARSER_LIB=$INFECTION/vendor/nikic/php-parser/lib timed instrument php "$here/proto/instrument.php" "$copy" "$source" "$out/manifest.json"
( cd "$copy" && PHP_INI_SCAN_DIR=":$HOME/ini/ours" SUPERCOV_EVIDENCE="$out/ours" timed coverage php vendor/bin/phpunit $(extension SupercovExtension) ) > "$out/coverage.log" 2>&1 || true
tail -5 "$out/coverage.log"
fresh
timed compile php "$here/proto/mutate.php" "$work" "$source" "$copy" "$out/mutants.json" "$filter"
timed plan python3 "$here/proto/plan.py" "$out/ours" "$out/mutants.json" "$out/judge"
( cd "$copy" && PHP_INI_SCAN_DIR=":$HOME/ini/mutants" SUPERCOV_OUT="$out/judge" SUPERCOV_THREADS=$(nproc) \
    timed judge php vendor/bin/phpunit $(extension SupercovMutantExtension) --stop-on-defect --fail-on-risky --fail-on-warning --do-not-cache-result ) > "$out/judge.log" 2>&1 || true
cat "$out/times.txt"
tail -c 1500 "$out/judge.log"
cat "$out/judge/crash.txt" 2>/dev/null | head -40 || true
python3 - "$out/judge/results.json" <<'PY'
import collections, json, sys
data = json.load(open(sys.argv[1]))
print(data["clock"])
print(collections.Counter((r["how"], r["v"]) for r in data["results"]))
print(collections.Counter(r["t"][:60] for r in data["results"] if r["v"] in ("error", "timeout")).most_common(12))
slow = sorted(data["results"], key=lambda r: -r["ms"])
print("slowest", [(r["n"], r["v"], round(r["ms"])) for r in slow[:8]])
print("sum of mutant time", round(sum(r["ms"] for r in slow)), "ms")
PY
