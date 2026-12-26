#!/usr/bin/env bash
# Whether a PHP parser written in Rust finds the ranges PHP's own tools do.
set -euxo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=$PWD/out
mkdir -p "$out" "$HOME/corpus" && cd "$HOME/corpus"
clone() { git clone -q --depth 1 "https://github.com/$1" "$(basename "$1")" && echo "$1 $(git -C "$(basename "$1")" rev-parse HEAD)" >> "$out/commits.txt"; }
for repo in sebastianbergmann/diff guzzle/psr7 nikic/PHP-Parser brick/math symfony/symfony laravel/framework sebastianbergmann/phpunit \
  WordPress/wordpress-develop phpstan/phpstan-src doctrine/orm composer/composer pestphp/pest; do clone "$repo"; done
find "$HOME/corpus" -name '*.php' -type f | sort > "$out/files.txt"
wc -l "$out/files.txt"
rustup update stable --no-self-update > /dev/null
cargo build --release --manifest-path "$here/parser/Cargo.toml"
"$here/parser/target/release/ranges" "$out/files.txt" > "$HOME/mago.txt" 2> "$out/mago.log" || { tail -20 "$out/mago.log"; exit 1; }
tail -3 "$out/mago.log"
php -d memory_limit=-1 "$here/parser/ranges.php" "$HOME/tools/infection/vendor" "$out/files.txt" > "$HOME/nikic.txt" 2> "$out/nikic.log" || { tail -20 "$out/nikic.log"; exit 1; }
tail -3 "$out/nikic.log"
python3 "$here/parser/compare.py" "$HOME/mago.txt" "$HOME/nikic.txt" | tee "$out/parser.txt"
