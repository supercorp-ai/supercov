#!/usr/bin/env bash
# Pest's own mutation testing on everything its tests cover, one mutant at a
# time and in parallel, and the command its parallel mode runs for a mutant.
set -uxo pipefail
name=$1
out=$PWD/out
work=$HOME/work/$name
mkdir -p "$out" "$HOME/ini/pcov"
printf 'extension=pcov.so\npcov.enabled=1\npcov.directory=%s\n' "$work/src" > "$HOME/ini/pcov/90.ini"
cd "$work"
plain() { sed 's/\x1b\[[0-9;]*m//g' "$1"; }
own() { # label arguments...
  local label=$1; shift
  PHP_INI_SCAN_DIR=":$HOME/ini/pcov" /usr/bin/time -a -f "$label %e s wall, %U user" -o "$out/times.txt" \
    timeout 1500 php vendor/bin/pest --mutate --everything --covered-only "$@" > "$out/$label.log" 2>&1
  echo "$label: exit $?" | tee -a "$out/times.txt"
  plain "$out/$label.log" | grep -E "Mutations|Score|Duration" | tail -4 | tee -a "$out/times.txt"
}
own parallel --parallel --processes=4
own alone
# The same command a mutant of the parallel run gets (MutationTest::start), without any mutant.
filter='--filter="::(.*)"'
{
  echo "== without the parallel variables"
  php vendor/bin/pest --bail "$filter"; echo "exit $?"
  echo "== with them"
  PARATEST=1 TEST_TOKEN=1 UNIQUE_TEST_TOKEN=1_abc LARAVEL_PARALLEL_TESTING=1 php vendor/bin/pest --bail "$filter"; echo "exit $?"
} > "$out/child.log" 2>&1
plain "$out/child.log" | grep -v "✓" | tail -n 60
composer show | grep -E "pestphp|phpunit/phpunit|paratest" | tee "$out/versions.txt"
if [ "$name" = termwind ]; then
  # The mutant our driver calls missed and the by-hand run calls caught.
  sed -n '98,102p' src/Html/InheritStyles.php
  python3 - <<'PY'
import pathlib
path = pathlib.Path("src/Html/InheritStyles.php")
lines = path.read_text().split("\n")
assert lines[99].strip() == "return $elements;", lines[99]
lines[99] = ""
path.write_text("\n".join(lines))
PY
  php vendor/bin/pest --stop-on-defect > "$out/mutant-267.log" 2>&1; echo "exit $?" >> "$out/mutant-267.log"
  plain "$out/mutant-267.log" | tail -n 60
fi
exit 0
