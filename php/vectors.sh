#!/usr/bin/env bash
# Each test's condition vectors, by the prototype and by the slow recorder.
set -euxo pipefail
name=$1
here=$(cd "$(dirname "$0")" && pwd)
out=$PWD/out
work=$HOME/work/$name
ask() { python3 -c "import sys; sys.path.insert(0, '$here'); import projects; print(projects.PROJECTS['$name'].get('$1', ''))"; }
source=$(ask source) major=$(ask phpunit)
export PHP_PARSER_LIB=$HOME/tools/infection/vendor/nikic/php-parser/lib
case $name in math*) export CALCULATOR=Native ;; esac
extension=$([ "$major" = 9 ] && echo "--extensions SupercovExtension" || echo "--extension SupercovExtension")
mkdir -p "$out/ours" "$out/slow" "$HOME/ini/ours" "$HOME/ini/slow" "$HOME/copy"
echo "auto_prepend_file=$here/proto/runtime.php" > "$HOME/ini/ours/90.ini"
echo "auto_prepend_file=$here/proto/slow_runtime.php" > "$HOME/ini/slow/90.ini"
run() { # label
  ( cd "$HOME/copy/$name" && PHP_INI_SCAN_DIR=":$HOME/ini/$1" SUPERCOV_EVIDENCE="$out/$1" php vendor/bin/phpunit $extension ) > "$out/$1.log" 2>&1 || echo "exit $?" >> "$out/$1.log"
  tail -4 "$out/$1.log"
}
rm -rf "$HOME/copy/$name" && cp -al "$work" "$HOME/copy/$name"
php "$here/proto/instrument.php" "$HOME/copy/$name" "$source" "$out/manifest.json"
run ours
rm -rf "$HOME/copy/$name" && cp -al "$work" "$HOME/copy/$name"
php "$here/proto/slow.php" "$HOME/copy/$name" "$source" "$out/table.json"
run slow
python3 -I "$here/compare_vectors.py" "$out/manifest.json" "$out/ours" "$out/table.json" "$out/slow" | tee "$out/vectors.txt"
