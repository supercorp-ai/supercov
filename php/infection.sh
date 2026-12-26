#!/usr/bin/env bash
# Infection on one project, in its quickest setup: PHPUnit writes the coverage
# with PCOV first, and the mutants run without a coverage extension loaded.
#
#   infection.sh <project> [default] [covering]
set -euxo pipefail
name=$1; shift
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-$PWD/out/infection}
work=$HOME/work/$name
mkdir -p "$out" "$HOME/ini/pcov"
ask() { python3 -c "import sys; sys.path.insert(0, '$here'); import projects; print(projects.PROJECTS['$name'].get('$1', ''))"; }
source=$(ask source) major=$(ask phpunit)
case $name in math*) export CALCULATOR=Native ;; esac
runner=vendor/bin/phpunit
if [ -n "${PHAR:-}" ]; then
  # PHPUnit's own archive renames the libraries it holds, so it does not load the project's.
  runner=$HOME/tools/phpunit.phar
  [ -f "$runner" ] || curl -sSfL -o "$runner" https://phar.phpunit.de/phpunit-13.5.6.phar
fi
timed() { /usr/bin/time -a -f "$1 %e s wall, %U user, %M KB" -o "$out/times.txt" "${@:2}"; }
printf 'extension=pcov.so\npcov.enabled=1\npcov.directory=%s\n' "$work/$source" > "$HOME/ini/pcov/90.ini"
cd "$work"
python3 - "$here" "$name" "$([ -z "${PHAR:-}" ] || echo "$runner")" <<'PY'
import sys
sys.path.insert(0, sys.argv[1])
import projects
print(projects.infection_config(sys.argv[2], sys.argv[3]).read_text())
PY
coverage=$HOME/coverage/$name
rm -rf "$coverage" && mkdir -p "$coverage"
PHP_INI_SCAN_DIR=":$HOME/ini/pcov" timed coverage php "$runner" --coverage-xml="$coverage/coverage-xml" --log-junit="$coverage/junit.xml" \
  $([ "$major" = 13 ] && echo --exclude-source-from-xml-coverage) > "$out/coverage.log" 2>&1 || true
tail -5 "$out/coverage.log"
for mode in "$@"; do
  rm -rf "$HOME/infection-tmp" && mkdir -p "$HOME/infection-tmp"
  TMPDIR="$HOME/infection-tmp" timed "$mode" php "$HOME/tools/infection/vendor/bin/infection" --configuration=infection.json --threads="$(nproc)" \
    --skip-initial-tests --coverage="$coverage" --no-progress --no-interaction --logger-github=false --logger-json="$out/$mode.json" \
    $([ "$mode" = covering ] && echo --only-covering-test-cases) > "$out/$mode.log" 2>&1 || true
  tail -25 "$out/$mode.log"
  python3 - "$out/$mode.json" <<'PY' || true
import json, sys
data = json.load(open(sys.argv[1]))
print(data["stats"])
short = {"stats": data["stats"], "verdicts": {}}
for status, rows in data.items():
    if status == "stats":
        continue
    for row in rows:
        m = row["mutator"]
        short["verdicts"][row["id"]] = [status, m["mutatorName"], m["originalFilePath"].split("/work/", 1)[-1], m["originalStartLine"], row["processOutput"][:600]]
json.dump(short, open(sys.argv[1], "w"))
PY
done
cat "$out/times.txt"
