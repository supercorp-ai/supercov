#!/usr/bin/env bash
# One project at a fixed commit in ~/work/<name>, with its dependencies.
set -euxo pipefail
name=$1
case $name in
  diff) repo=sebastianbergmann/diff ref=14223ec ;;
  psr7) repo=guzzle/psr7 ref=82a3b59 ;;
  php-parser) repo=nikic/PHP-Parser ref=de4244d ;;
  math | math-part | math13) repo=brick/math ref=07741d2 ;;
  termwind) repo=nunomaduro/termwind ref=9b85ae4 ;;
  period) repo=spatie/period ref=395ae5c ;;
  pennant) repo=laravel/pennant ref=a50a93e ;;
esac
mkdir -p "$HOME/work"
git clone -q "https://github.com/$repo" "$HOME/work/$name"
cd "$HOME/work/$name"
git checkout -q "$ref"
export COMPOSER_ROOT_VERSION
case $name in
  php-parser) COMPOSER_ROOT_VERSION=dev-master ;;
  termwind) COMPOSER_ROOT_VERSION=2.x-dev ;;
  pennant) COMPOSER_ROOT_VERSION=1.x-dev ;;
  *) COMPOSER_ROOT_VERSION=dev-main ;;
esac
case $name in
  diff) composer require -q --dev shipmonk/turbocov-phpunit:^0.2 --no-update ;;
  math13)
    composer remove -q --dev phpstan/phpstan phpstan/phpstan-phpunit --no-update
    composer require -q --dev phpunit/phpunit:^13.5 shipmonk/turbocov-phpunit:^0.2 --no-update
    ;;
esac
# turbocov is loaded by the commands that name it, so composer must not ask for it.
composer update --no-progress --prefer-dist --no-interaction --ignore-platform-req=ext-turbocov
[ -z "${PARATEST:-}" ] || composer require --dev brianium/paratest --no-progress --no-interaction --ignore-platform-req=ext-turbocov -W
composer show | grep -E "phpunit/phpunit|php-code-coverage|turbocov" || true
# Infection shuffles the tests of its first run unless the order is written down.
# PHP-Parser's suite fails when shuffled, and verdicts must be repeatable.
case $name in
  psr7 | php-parser) sed 's/<phpunit /<phpunit executionOrder="default" /' phpunit.xml.dist > phpunit.xml ;;
  pennant) sed 's/^<phpunit$/<phpunit executionOrder="default"/' phpunit.xml.dist > phpunit.xml ;;
  period) cp phpunit.xml.dist phpunit.xml ;;
  math | math-part | math13) sed -i 's/<phpunit /<phpunit executionOrder="default" /' phpunit.xml ;;
  termwind) # Its settings are in an old form, which PHPUnit stops accepting once something new is added.
    python3 -c "
import re, pathlib
text = pathlib.Path('phpunit.xml.dist').read_text()
pathlib.Path('phpunit.xml').write_text(re.sub(r'(?s)<filter>.*</filter>', '<source><include><directory suffix=\".php\">./src</directory></include></source>', text))" ;;
esac
grep -n -A3 "<phpunit" phpunit.xml
# The same configuration with turbocov's driver named in it.
if [ -d vendor/shipmonk/turbocov-phpunit ]; then
  python3 - <<'PY'
import pathlib, re
source = pathlib.Path("phpunit.xml").read_text()
driver = '<coverage driver="ShipMonk\\Turbocov\\TurbocovDriver"/>'
pathlib.Path("phpunit.turbocov.xml").write_text(source.replace("<source", driver + "\n    <source", 1))
PY
  cat phpunit.turbocov.xml
fi
