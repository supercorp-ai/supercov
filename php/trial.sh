#!/usr/bin/env bash
# The prototype on one project: instrument a copy, run its suite, and take the
# same run from Xdebug.
set -euxo pipefail
name=$1
here=$(cd "$(dirname "$0")" && pwd)
out=$PWD/out
work=$HOME/work/$name
source=$(python3 -c "import sys; sys.path.insert(0, '$here'); import projects; print(projects.PROJECTS['$name']['source'])")
export PHP_PARSER_LIB=$HOME/tools/infection/vendor/nikic/php-parser/lib
case $name in math*) export CALCULATOR=Native ;; esac
major=$(python3 -c "import sys; sys.path.insert(0, '$here'); import projects; print(projects.PROJECTS['$name']['phpunit'])")
extension=$([ "$major" = 9 ] && echo "--extensions SupercovExtension" || echo "--extension SupercovExtension")
php "$here/proto/bench.php" | tee "$out/bench.txt"
# Xdebug needs hours for these two suites, so it is compared on the classes whose tests are quick.
case $name in
  diff) sed -i 's#<directory>tests</directory>#<directory>tests</directory><exclude>tests/Output/Integration</exclude>#' "$work/phpunit.xml" ;;
  math) sed -i 's#<directory>tests</directory>#<directory>tests</directory><exclude>tests/BigDecimalTest.php</exclude><exclude>tests/BigIntegerTest.php</exclude>#' "$work/phpunit.xml" ;;
esac
grep -n "exclude\|<directory" "$work/phpunit.xml" || true

rm -rf "$HOME/copy/$name" && mkdir -p "$HOME/copy" && cp -al "$work" "$HOME/copy/$name"
php "$here/proto/instrument.php" "$HOME/copy/$name" "$source" "$out/manifest.json"

mkdir -p "$HOME/ini/ours" "$HOME/ini/theirs"
echo "auto_prepend_file=$here/proto/runtime.php" > "$HOME/ini/ours/90.ini"
printf 'auto_prepend_file=%s\nzend_extension=xdebug.so\nxdebug.mode=coverage\n' "$here/proto/xdebug_runtime.php" > "$HOME/ini/theirs/90.ini"

run() { # directory, label, environment...
  local where=$1 label=$2; shift 2
  mkdir -p "$out/$label"
  ( cd "$where" && /usr/bin/time -f "%e s wall" -o "$out/$label.time" env "$@" SUPERCOV_EVIDENCE="$out/$label" \
      php vendor/bin/phpunit $extension > "$out/$label.log" 2>&1 ) || echo "exit $?" >> "$out/$label.log"
  tail -4 "$out/$label.log"; cat "$out/$label.time"
}
( cd "$work" && /usr/bin/time -f "%e s wall" php vendor/bin/phpunit | tail -4 )
run "$HOME/copy/$name" ours PHP_INI_SCAN_DIR=":$HOME/ini/ours"
  run "$work" xdebug-lines PHP_INI_SCAN_DIR=":$HOME/ini/theirs" SUPERCOV_XDEBUG=lines SUPERCOV_SOURCE="$work/$source"
  run "$work" xdebug-branches PHP_INI_SCAN_DIR=":$HOME/ini/theirs" SUPERCOV_XDEBUG=branches SUPERCOV_SOURCE="$work/$source"
# The opcodes Xdebug's branches are numbered by.
php -d zend_extension=xdebug.so -d xdebug.mode=coverage -d opcache.enable_cli=1 -d opcache.optimization_level=0 \
  -d opcache.opt_debug_level=0x10000 -d opcache.file_update_protection=0 -r '
    foreach (new RecursiveIteratorIterator(new RecursiveDirectoryIterator($argv[1], FilesystemIterator::SKIP_DOTS)) as $file) {
        if ($file->getExtension() === "php") { fwrite(STDERR, "FILE " . substr($file->getPathname(), strlen($argv[1]) + 1) . "\n"); opcache_compile_file($file->getPathname()); }
    }' "$work/$source" 2> "$out/opcodes.txt" || true
ls -la "$out"; head -40 "$out/opcodes.txt"
