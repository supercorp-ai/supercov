#!/usr/bin/env bash
# The coverage drivers and Infection, installed beside the projects and loaded
# only by the commands that name them.
set -euxo pipefail
mkdir -p "$HOME/tools" out
ext=$(php -r 'echo ini_get("extension_dir");')
lscpu | grep -E "Model name|^CPU\(s\)" | tee out/machine.txt
php -v | tee -a out/machine.txt
php -m | tr '\n' ' ' | tee -a out/machine.txt
ls "$ext" | tr '\n' ' '

# PCOV and Xdebug: setup-php's build ships both, switched off.
for driver in pcov xdebug; do
  [ -f "$ext/$driver.so" ] && continue
  version=$(php -r 'echo PHP_MAJOR_VERSION, ".", PHP_MINOR_VERSION;')
  sudo apt-get install -y "php$version-$driver" || true
  sudo phpdismod "$driver" || true
done
[ -f "$ext/pcov.so" ] || sudo pie install pecl/pcov --skip-enable-extension
[ -f "$ext/xdebug.so" ] || sudo pie install xdebug/xdebug --skip-enable-extension

# turbocov twice: under its own name, and as PCOV for PHPUnit before 13.3.
git clone -q --branch 0.2.0 --depth 1 https://github.com/shipmonk-rnd/turbocov "$HOME/tools/turbocov"
(
  cd "$HOME/tools/turbocov"
  phpize >/dev/null
  ./configure --enable-turbocov >/dev/null
  make -j"$(nproc)" >/dev/null
  sudo cp modules/turbocov.so "$ext/turbocov.so"
  make distclean >/dev/null
  ./configure --enable-turbocov --enable-turbocov-impersonate-pcov >/dev/null
  make -j"$(nproc)" >/dev/null
  sudo cp modules/*.so "$ext/turbocov_as_pcov.so"
)

mkdir -p "$HOME/tools/infection"
(
  cd "$HOME/tools/infection"
  composer init -q --name=scratch/infection
  composer config allow-plugins.infection/extension-installer true
  composer require -q infection/infection:0.35.16
  vendor/bin/infection --version
)
{
  php -d extension=pcov.so --ri pcov | grep -i version || true
  php -d zend_extension=xdebug.so -v | grep -i xdebug || true
  php -d extension=turbocov.so --ri turbocov | head -12 || true
  php -d extension=turbocov_as_pcov.so --ri pcov | head -8 || true
  "$HOME/tools/infection/vendor/bin/infection" --version || true
} | tee -a out/machine.txt
