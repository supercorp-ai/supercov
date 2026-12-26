#!/usr/bin/env bash
# Pest's own mutation testing on everything its tests cover, one mutant at a
# time and in parallel, and ours, on one machine. Not with --processes, which
# makes Pest count every mutant as tested (pestphp/pest issues 1937 and 2018).
set -uxo pipefail
name=$1
here=$(cd "$(dirname "$0")" && pwd)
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
OUT=$out/ours "$here/mutants.sh" "$name" > "$out/ours.log" 2>&1
sed 's/^/ours /' "$out/ours/times.txt" | tee -a "$out/times.txt"
own parallel --parallel
own alone
composer show | grep -E "pestphp|phpunit/phpunit|paratest" | tee "$out/versions.txt"
exit 0
