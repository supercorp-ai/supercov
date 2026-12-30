#!/usr/bin/env bash
# How long PHPUnit or Pest takes to build its suite, whole and of one test file.
set -euo pipefail
project="$1"; work="$(mktemp -d)"; tool=vendor/bin/phpunit
case "$project" in
  psr7) repo=guzzle/psr7 ref=82a3b59 as=dev-main ;;
  php-parser) repo=nikic/PHP-Parser ref=de4244d as=dev-master ;;
  pennant) repo=laravel/pennant ref=a50a93e as=1.x-dev ;;
  diff) repo=sebastianbergmann/diff ref=14223ec as=dev-main ;;
  termwind) repo=nunomaduro/termwind ref=9b85ae4 as=2.x-dev tool=vendor/bin/pest ;;
  period) repo=spatie/period ref=395ae5c as=dev-main tool=vendor/bin/pest ;;
  brick-math) repo=brick/math ref=HEAD as=dev-main; export CALCULATOR=Native ;;
esac
git clone -q "https://github.com/$repo" "$work/$project"; cd "$work/$project"; git -c advice.detachedHead=false checkout -q "$ref"
COMPOSER_ROOT_VERSION="$as" composer update -q --no-progress --prefer-dist --no-interaction
[ -f phpunit.xml ] || cp phpunit.xml.dist phpunit.xml
took() { local from to; from=$(date +%s%N); "$@" > "$work/out" 2>&1 || true; to=$(date +%s%N); echo $(((to - from) / 1000000)); }
middle() { sort -n | awk '{a[NR]=$1} END {print a[int((NR+1)/2)]}'; }
rounds=9; [ "$project" != brick-math ] || rounds=3
echo "RESULT $project php alone $(for _ in $(seq 9); do took php -r '1;'; done | middle) ms"
echo "RESULT $project version $(for _ in $(seq 9); do took php $tool --version; done | middle) ms"
echo "RESULT $project whole $(for _ in $(seq $rounds); do took php $tool --list-tests; done | middle) ms, $(grep -c '^ - ' "$work/out") tests"
mapfile -t files < <(find tests test -name '*Test.php' 2>/dev/null | sort)
echo "RESULT $project ${#files[@]} test files"
for file in "${files[@]}"; do
  ms=$(for _ in 1 2 3; do took php $tool --list-tests "$file"; done | middle)
  echo "FILE $project $ms ms, $(grep -c '^ - ' "$work/out") tests, $file"
done | sort -t' ' -k3 -n > "$work/files"
cat "$work/files"
echo "RESULT $project one file: middle $(awk '{print $3}' "$work/files" | middle) ms, longest $(tail -1 "$work/files")"
