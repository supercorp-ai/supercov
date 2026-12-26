#!/usr/bin/env bash
# PCOV and Infection only.
set -euxo pipefail
mkdir -p "$HOME/tools/infection" out
ext=$(php -r 'echo ini_get("extension_dir");')
{ lscpu | grep -E "Model name|^CPU\(s\)"; php -v; } | tee out/machine.txt
[ -f "$ext/pcov.so" ] || { sudo apt-get install -y php8.5-pcov && sudo phpdismod pcov; } || sudo pie install pecl/pcov --skip-enable-extension
cd "$HOME/tools/infection"
composer init -q --name=scratch/infection
composer config allow-plugins.infection/extension-installer true
composer require -q infection/infection:0.35.16
vendor/bin/infection --version
