#!/usr/bin/env bash
# Run both PHP schedulers against the same tests and dependencies.
set -euo pipefail

project="$1"
out="$(mkdir -p "$2" && cd "$2" && pwd)"
here="$(cd "$(dirname "$0")" && pwd)"
jobs="${JOBS:-$(nproc)}"
work="$(mktemp -d)"

filter=() excludes='[]' tool=infection source=src
case "$project" in
  psr7) repo=guzzle/psr7 ref=82a3b59 as=dev-main ;;
  # Its two parsers are generated tables with 8,000 mutants each.
  php-parser) repo=nikic/PHP-Parser ref=de4244d as=dev-master source=lib/PhpParser excludes='["Parser/Php7.php", "Parser/Php8.php"]' ;;
  # A Laravel package: each test starts an application, with a database in memory.
  pennant) repo=laravel/pennant ref=a50a93e as=1.x-dev ;;
  # Its tests take half a minute, and mutants of its core run out of time or memory.
  diff) repo=sebastianbergmann/diff ref=14223ec as=dev-main ;;
  termwind) repo=nunomaduro/termwind ref=9b85ae4 as=2.x-dev tool=pest ;;
  period) repo=spatie/period ref=395ae5c as=dev-main tool=pest ;;
  *) echo "unknown project $project" >&2; exit 2 ;;
esac

git clone -q "https://github.com/$repo" "$work/$project"
cd "$work/$project"
git -c advice.detachedHead=false checkout -q "$ref"
COMPOSER_ROOT_VERSION="$as" composer update --no-progress --prefer-dist --no-interaction

# Infection shuffles the tests of its first run unless their order is written
# down, and PHP-Parser's suite fails when shuffled.
[ -f phpunit.xml ] || cp phpunit.xml.dist phpunit.xml
case "$project" in
  psr7 | php-parser) sed -i 's/<phpunit /<phpunit executionOrder="default" /' phpunit.xml ;;
  pennant) sed -i 's/^<phpunit$/<phpunit executionOrder="default"/' phpunit.xml ;;
  # Its settings are in an old form that names its sources as a filter.
  termwind) perl -0pi -e 's{<filter>.*</filter>}{<source><include><directory suffix=".php">./src</directory></include></source>}s' phpunit.xml ;;
esac
if [ "$tool" = pest ]; then command=(vendor/bin/pest); else command=(vendor/bin/phpunit); fi
command=(php -d disable_functions=pcntl_fork "${command[@]}")
if [ "$project" = php-parser ]; then
  while read -r file; do filter+=(--file "$file"); done < <(find lib -name '*.php' ! -name Php7.php ! -name Php8.php)
fi

git add -A
git -c user.name=benchmark -c user.email=benchmark@localhost commit -q --allow-empty -m benchmark

# seconds <tool> <round> <step> <log> <command...>
seconds() {
  local tool="$1" round="$2" step="$3" log="$4" from to status=0
  from=$(date +%s.%N)
  "${@:5}" > "$log" 2>&1 || status=$?
  to=$(date +%s.%N)
  jq -nc --arg tool "$tool" --argjson round "$round" --arg step "$step" --argjson exit "$status" \
    --argjson seconds "$(echo "$to - $from" | bc)" '$ARGS.named' | tee -a "$out/times.jsonl"
  return "$status"
}

supercov() {
  local SUPERCOV_BIN="$RUNNER_TEMP/bin/$2"
  # What an earlier round recorded is out of the way.
  [ ! -d .supercov ] || mv .supercov "$work/supercov-before-$1"
  # Its time to measure and its time for the mutants.
  seconds supercov "$1" coverage "$out/supercov-coverage-$1.log" env SUPERCOV_MUTANTS=1 "$SUPERCOV_BIN" -- "${command[@]}" --fail-on-risky --fail-on-warning
  seconds supercov "$1" mutants "$out/supercov-$1.log" env SUPERCOV_STRONG_JOBS="$jobs" "$SUPERCOV_BIN" runs latest mutants test --json ${filter[@]+"${filter[@]}"}
  "$SUPERCOV_BIN" runs latest mutants --format jsonl --output "$work/all-$1.jsonl" > /dev/null
  jq -c --argjson excludes "$excludes" '.file as $file | select(any($excludes[]; . as $each | $file | endswith($each)) | not)' "$work/all-$1.jsonl" > "$out/supercov-$1.jsonl"
  python3 -B "$here/control-record.py" "$SUPERCOV_BIN" "$out" "$1"
}

: > "$out/times.jsonl"
{ nproc; lscpu | grep 'Model name'; php -v; composer show 2>/dev/null | grep -E '^(phpunit/phpunit|pestphp/pest) '; } > "$out/machine.txt"

git rev-parse HEAD > "$out/workspace.txt"
git rev-parse HEAD^ > "$out/revision.txt"
sha256sum composer.lock > "$out/dependencies.txt"
cp "$RUNNER_TEMP/bin/"*.sha256 "$RUNNER_TEMP/bin/"*.commit "$out/"
"${command[@]}" > "$out/plain.log" 2>&1
# One warm-up for each binary. Then run one pair in each order.
supercov 0 before
supercov 1 candidate
supercov 2 before
supercov 3 candidate
supercov 4 candidate
supercov 5 before
