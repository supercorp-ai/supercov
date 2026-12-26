#!/usr/bin/env bash
# Whether the prototype, measured on PHP 8.5, does the same on another PHP.
set -uxo pipefail
name=$1
here=$(cd "$(dirname "$0")" && pwd)
out=$PWD/out
mkdir -p "$HOME/tools/infection" "$out"
php -v | tee "$out/machine.txt"
php -m | grep -E "^(pcntl|posix)$" | tee -a "$out/machine.txt"
( cd "$HOME/tools/infection" && composer init -q --name=scratch/infection && composer config allow-plugins.infection/extension-installer true \
  && composer require -q infection/infection:0.35.16 --ignore-platform-req=php+ )
"$here/project.sh" "$name"
( cd "$HOME/work/$name" && vendor/bin/phpunit --do-not-cache-result ) > "$out/plain.log" 2>&1; echo "plain exit $?" | tee -a "$out/machine.txt"
tail -n 12 "$out/plain.log"
"$here/mutants.sh" "$name"
python3 "$here/report.py" "$out/manifest.json" "$out/ours" | tee "$out/report.txt"
# Files of phpstan-src that the Rust parser rejects and nikic/php-parser reads.
c=a8ddd61b1a857526d9ee92a5d87c48964d9127d4
for file in tests/PHPStan/Analyser/data/partial-function-application-positions.php \
  tests/PHPStan/Rules/Classes/data/instantiation-partial-function-application.php \
  tests/PHPStan/Rules/Methods/data/partial-function-application-method-arguments.php \
  turbo-ext/tests/parser-fixtures/partial-function-application.php; do
  curl -sSf "https://raw.githubusercontent.com/phpstan/phpstan-src/$c/$file" -o /tmp/one.php
  echo "$file: $(php -l /tmp/one.php 2>&1 | grep -v '^$' | head -1)" | tee -a "$out/syntax.txt"
done
