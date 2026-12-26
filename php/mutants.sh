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
# Judged twice: as PHP comes, and with its compiled code shared between the processes.
mkdir -p "$HOME/ini/mutants-opcache" "$out/judge-opcache"
{ cat "$HOME/ini/mutants/90.ini"; printf 'opcache.enable_cli=1\nopcache.file_update_protection=0\n'; } > "$HOME/ini/mutants-opcache/90.ini"
cp "$out/judge/plan.json" "$out/judge-opcache/"
for variant in "" -opcache; do
  ( cd "$copy" && PHP_INI_SCAN_DIR=":$HOME/ini/mutants$variant" SUPERCOV_OUT="$out/judge$variant" SUPERCOV_THREADS=$(nproc) \
      timed "judge$variant" php vendor/bin/phpunit $(extension SupercovMutantExtension) --stop-on-defect --fail-on-risky --fail-on-warning --do-not-cache-result ) > "$out/judge$variant.log" 2>&1 || true
  tail -c 600 "$out/judge$variant.log"
  head -40 "$out/judge$variant/crash.txt" 2>/dev/null || true
  python3 "$here/show.py" "$out" "$variant" || true
done
