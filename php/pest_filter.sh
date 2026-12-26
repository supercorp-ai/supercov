#!/usr/bin/env bash
# Why every mutant counts as caught in `pest --mutate`: the command it runs for
# a mutant, without any mutant.
set -uxo pipefail
cd "$HOME/work/termwind"
out=$OLDPWD/out
filter='--filter="a::(.*)it.renders.the.element"'
for arguments in "--bail" "--bail --parallel --processes=4" "--mutate --everything --covered-only --bail"; do
  timeout 300 php vendor/bin/pest $arguments "$filter" > pest.log 2>&1
  echo "pest $arguments $filter: exit $?" | tee -a "$out/pest-filter.txt"
  tail -n 12 pest.log | tee -a "$out/pest-filter.txt"
done
grep -rn "originalArguments\|start(" vendor/pestphp/pest-plugin-mutate/src/Tester/*.php | head | tee -a "$out/pest-filter.txt"
printf 'extension=pcov.so\npcov.enabled=1\npcov.directory=%s\n' "$PWD/src" > "$HOME/pcov.ini" && mkdir -p "$HOME/ini/pcov" && mv "$HOME/pcov.ini" "$HOME/ini/pcov/90.ini"
# One mutated class, seen from the inside: what a mutant's process prints.
cat > "$HOME/spy.php" <<'PHP'
<?php
if (getenv('MUTATION_FILE') !== false || array_filter(array_keys(getenv()), fn ($name) => str_contains($name, 'MUTAT'))) {
    $argv = $_SERVER['argv'] ?? [];
    register_shutdown_function(static function () use ($argv): void {
        file_put_contents(getenv('SPY'), json_encode(['argv' => $argv, 'error' => error_get_last(), 'env' => array_filter(getenv(), fn ($name) => str_contains($name, 'MUTAT'), ARRAY_FILTER_USE_KEY)], JSON_UNESCAPED_SLASHES) . "\n", FILE_APPEND);
    });
    ob_start(static function (string $text): string {
        file_put_contents(getenv('SPY') . '.out', "\n=====\n" . $text, FILE_APPEND);
        return $text;
    });
}
PHP
echo "auto_prepend_file=$HOME/spy.php" >> "$HOME/ini/pcov/90.ini"
SPY="$out/spy.txt" PHP_INI_SCAN_DIR=":$HOME/ini/pcov" timeout 300 php vendor/bin/pest --mutate --class='Termwind\Actions\StyleToMethod' --covered-only > pest.log 2>&1
echo "exit $?"; tail -n 40 pest.log | tee "$out/pest-one-class.txt"
head -c 3000 "$out/spy.txt"; echo; head -c 6000 "$out/spy.txt.out"
exit 0
