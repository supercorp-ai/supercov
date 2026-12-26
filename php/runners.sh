#!/usr/bin/env bash
# Whether the prototype works under Pest and under ParaTest.
set -euxo pipefail
name=$1
here=$(cd "$(dirname "$0")" && pwd)
out=$PWD/out
work=$HOME/work/$name copy=$HOME/copy/$name
export PHP_PARSER_LIB=$HOME/tools/infection/vendor/nikic/php-parser/lib CALCULATOR=Native
mkdir -p "$out" "$HOME/ini/ours" "$HOME/copy"
echo "auto_prepend_file=$here/proto/runtime.php" > "$HOME/ini/ours/90.ini"
timed() { /usr/bin/time -a -f "$1 %e s wall, %U user, %M KB" -o "$out/times.txt" "${@:2}"; }
rm -rf "$copy" && cp -al "$work" "$copy"
php "$here/proto/instrument.php" "$copy" src "$out/manifest.json"
# Named in the copy's own settings, the extension is loaded by every runner.
python3 - "$copy/phpunit.xml" <<'PY'
import pathlib, sys
path = pathlib.Path(sys.argv[1])
text = path.read_text().replace("</phpunit>", '    <extensions><bootstrap class="SupercovExtension"/></extensions>\n</phpunit>')
path.unlink()
path.write_text(text)
PY
cat "$copy/phpunit.xml"
one() { # label command...
  local label=$1; shift
  ( cd "$work" && timed "plain-$label" "$@" ) > "$out/plain-$label.log" 2>&1 || echo "exit $?" >> "$out/plain-$label.log"
  mkdir -p "$out/$label"
  ( cd "$copy" && PHP_INI_SCAN_DIR=":$HOME/ini/ours" SUPERCOV_EVIDENCE="$out/$label" timed "$label" "$@" ) > "$out/$label.log" 2>&1 || echo "exit $?" >> "$out/$label.log"
  for log in "plain-$label" "$label"; do tail -n 6 "$out/$log.log"; done
  ls "$out/$label" | head -12
}
if [ "$name" = termwind ]; then
  one alone php vendor/bin/pest
  one parallel php vendor/bin/pest --parallel --processes=4
else
  one alone php vendor/bin/phpunit
  one parallel php vendor/bin/paratest --processes=4
fi
python3 "$here/report.py" "$out/manifest.json" "$out/alone"
python3 "$here/report.py" "$out/manifest.json" "$out/parallel"
python3 "$here/same_tests.py" "$out/manifest.json" "$out/alone" "$out/parallel" | cut -c1-1500 | tee "$out/same.txt"
if [ "$name" = termwind ]; then
  OUT="$out/mutants" "$here/mutants.sh" "$name"
  # Pest's own mutation testing, on everything its tests cover.
  printf 'extension=pcov.so\npcov.enabled=1\npcov.directory=%s\n' "$work/src" > "$HOME/ini/pcov.ini"
  mkdir -p "$HOME/ini/pcov" && mv "$HOME/ini/pcov.ini" "$HOME/ini/pcov/90.ini"
  ( cd "$work" && PHP_INI_SCAN_DIR=":$HOME/ini/pcov" timed pest-mutate timeout 900 php vendor/bin/pest --mutate --everything --covered-only --parallel --processes=4 ) > "$out/pest-mutate.log" 2>&1 || echo "exit $?" >> "$out/pest-mutate.log"
  tail -15 "$out/pest-mutate.log"
fi
cat "$out/times.txt"
