#!/usr/bin/env bash
# One project of the PHP mutation benchmark: the project's usual tool and
# Supercov on every mutant, taking turns, each round from nothing.
#
#   benchmarks/mutation-php/run-job.sh <project> <out-dir> [rounds]
#
# PHPUnit projects are compared with Infection in its quickest setup: PHPUnit
# writes the coverage with PCOV first, and the mutants run without a coverage
# extension. Pest projects are compared with Pest's own `--mutate`, alone and
# with `--parallel`; not with `--processes`, which makes Pest count every
# mutant as tested (pestphp/pest issues 1937 and 2018).
#
# Needs PHP 8.5 with Composer and PCOV (installed, not enabled), git, jq, and
# SUPERCOV_BIN (the supercov binary).
set -euo pipefail

project="$1"
out="$(mkdir -p "$2" && cd "$2" && pwd)"
rounds="${3:-1}"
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
  brick-math) repo=brick/math ref=07741d2dadda938a69fb89f21fd8dc187178bb4b as=1.x-dev ;;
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
[ "$project" != brick-math ] || export CALCULATOR=Native
if [ "$tool" = pest ]; then command=(vendor/bin/pest); else command=(vendor/bin/phpunit); fi
if [ "$project" = php-parser ]; then
  while read -r file; do filter+=(--file "$file"); done < <(find lib -name '*.php' ! -name Php7.php ! -name Php8.php)
fi

if [ "$tool" = infection ]; then
  mkdir "$work/infection"
  (cd "$work/infection" && composer init -q --name=benchmark/infection \
    && composer config allow-plugins.infection/extension-installer true \
    && composer require -q infection/infection:0.35.16)
  jq -n --arg source "$source" --argjson excludes "$excludes" \
    '{source: ({directories: [$source]} + if $excludes == [] then {} else {excludes: $excludes} end), mutators: {"@default": true}}' > infection.json
fi
mkdir "$work/pcov"
printf 'extension=pcov.so\npcov.enabled=1\npcov.directory=%s\n' "$PWD/$source" > "$work/pcov/90.ini"
with_pcov() { PHP_INI_SCAN_DIR=":$work/pcov" "$@"; }
export -f with_pcov; export work

git add -A
git -c user.name=benchmark -c user.email=benchmark@localhost commit -q --allow-empty -m benchmark

# seconds <tool> <round> <step> <log> <command...>
seconds() {
  local tool="$1" round="$2" step="$3" log="$4" from to status=0
  from=$(date +%s.%N)
  timeout 6300 bash -c '"$@"' _ "${@:5}" > "$log" 2>&1 || status=$?
  to=$(date +%s.%N)
  jq -nc --arg tool "$tool" --argjson round "$round" --arg step "$step" --argjson exit "$status" \
    --argjson seconds "$(echo "$to - $from" | bc)" '$ARGS.named' | tee -a "$out/times.jsonl"
}

infection() {
  local fresh exclude=()
  fresh="$(mktemp -d)"
  mkdir "$fresh/coverage" "$fresh/tmp"
  [ "$project" != diff ] || exclude=(--exclude-source-from-xml-coverage)
  seconds infection "$1" coverage "$out/infection-coverage-$1.log" with_pcov php vendor/bin/phpunit \
    --coverage-xml="$fresh/coverage/coverage-xml" --log-junit="$fresh/coverage/junit.xml" "${exclude[@]}"
  seconds infection "$1" mutants "$out/infection-$1.log" env TMPDIR="$fresh/tmp" php "$work/infection/vendor/bin/infection" \
    --configuration=infection.json --threads="$jobs" --skip-initial-tests --coverage="$fresh/coverage" \
    --no-progress --no-interaction --logger-github=false --logger-json="$out/infection-$1.json"
  # It ends with 0 or, below a score, with 1: what it writes says that it ran.
  [ -s "$out/infection-$1.json" ] || tail -40 "$out/infection-$1.log" >&2
}

pest() {
  seconds pest-parallel "$1" mutants "$out/pest-parallel-$1.log" with_pcov php vendor/bin/pest --mutate --everything --covered-only --parallel
  seconds pest "$1" mutants "$out/pest-$1.log" with_pcov php vendor/bin/pest --mutate --everything --covered-only
}

supercov() {
  # What an earlier round recorded is out of the way.
  [ ! -d .supercov ] || mv .supercov "$work/supercov-before-$1"
  # Its time to measure and its time for the mutants.
  seconds supercov "$1" coverage "$out/supercov-coverage-$1.log" env SUPERCOV_MUTANTS=1 "$SUPERCOV_BIN" -- "${command[@]}" --fail-on-risky --fail-on-warning
  seconds supercov "$1" mutants "$out/supercov-$1.log" env SUPERCOV_STRONG_JOBS="$jobs" "$SUPERCOV_BIN" runs latest mutants test --budget 6000 --json --file src/BigNumber.php
  "$SUPERCOV_BIN" runs latest mutants --format jsonl --output "$work/all-$1.jsonl" > /dev/null
  jq -c --argjson excludes "$excludes" '.file as $file | select(any($excludes[]; . as $each | $file | endswith($each)) | not)' "$work/all-$1.jsonl" > "$out/supercov-$1.jsonl"
}

: > "$out/times.jsonl"
{ nproc; lscpu | grep 'Model name'; php -v; composer show 2>/dev/null | grep -E '^(phpunit/phpunit|pestphp/pest) '; } > "$out/machine.txt"
# One warm-up. Attribute the cost to individual tests and classes.
php "${command[@]}" --log-junit="$out/junit.xml" > "$out/plain.log" 2>&1
for version in supercov before; do
  SUPERCOV_BIN="$RUNNER_TEMP/bin/$version"
  supercov "$version"
done
jq -se 'length == 4 and all(.exit == 0)' "$out/times.jsonl"
for version in supercov before; do
  jq -sc 'map(select(.file == "src/BigNumber.php") | [.id, .span, .original, .replacement, .weak, .strong.status]) | sort' "$out/supercov-$version.jsonl" > "$out/$version.json"
  jq -e 'length == 233 and all(.[5] == "killed" or .[5] == "survived")' "$out/$version.json"
done
cmp "$out/before.json" "$out/supercov.json"
