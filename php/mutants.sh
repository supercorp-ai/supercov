#!/usr/bin/env bash
# The mutation prototype on one project: coverage run, compile the mutants,
# judge them. Each step is timed; the total is what a user would wait for.
set -euxo pipefail
name=$1
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-$PWD/out}
work=$HOME/work/$name
ask() { python3 -c "import sys; sys.path.insert(0, '$here'); import projects; print(projects.PROJECTS['$name'].get('$1', ''))"; }
source=$(ask source) major=$(ask phpunit) filter=$(ask filter) runner=$(ask runner)
runner=${runner:-vendor/bin/phpunit}
export INFECTION=$HOME/tools/infection
case $name in math*) export CALCULATOR=Native ;; esac
timed() { /usr/bin/time -a -f "$1 %e s wall, %U user, %M KB" -o "$out/times.txt" "${@:2}"; }

copy=$HOME/copy/$name
fresh() { rm -rf "$copy" && mkdir -p "$HOME/copy" && timed copy cp -al "$work" "$copy"; }
mkdir -p "$out/ours" "$out/judge" "$HOME/ini/ours" "$HOME/ini/mutants"
echo "auto_prepend_file=$here/proto/runtime.php" > "$HOME/ini/ours/90.ini"
echo "auto_prepend_file=$here/proto/mutant_runtime.php" > "$HOME/ini/mutants/90.ini"
[ -z "${COVERS:-}" ] || export SUPERCOV_COVERS=1
extension() { [ "$major" = 9 ] && echo "--extensions $1" || echo "--extension $1"; }

fresh
PHP_PARSER_LIB=$INFECTION/vendor/nikic/php-parser/lib timed instrument php "$here/proto/instrument.php" "$copy" "$source" "$out/manifest.json"
( cd "$copy" && PHP_INI_SCAN_DIR=":$HOME/ini/ours" SUPERCOV_EVIDENCE="$out/ours" timed coverage php $runner $(extension SupercovExtension) ) > "$out/coverage.log" 2>&1 || true
tail -5 "$out/coverage.log"
fresh
timed compile php "$here/proto/mutate.php" "$work" "$source" "$copy" "$out/mutants.json" "$filter"
timed plan python3 "$here/proto/plan.py" "$out/ours" "$out/mutants.json" "$out/judge"
timed workers "$here/workers.sh" copy "$copy" "$(nproc)"
# The project's order and history options are set aside: tests are chosen by number.
flags="--order-by default --stop-on-defect --fail-on-risky --fail-on-warning $([ "$major" = 13 ] && echo --do-not-record-test-run-history || echo --do-not-cache-result)"
PHP_INI_SCAN_DIR=":$HOME/ini/mutants" SUPERCOV_OUT="$out/judge" SUPERCOV_THREADS=$(nproc) \
  timed judge "$here/workers.sh" run "$copy" "$(nproc)" "$out/judge" php $runner $(extension SupercovMutantExtension) $flags || echo "judge failed"
tail -c 600 "$out/judge/worker-0.log"
head -40 "$out/judge/crash.txt" 2>/dev/null || true
python3 "$here/show.py" "$out" || true
