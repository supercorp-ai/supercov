#!/usr/bin/env bash
# Where the first build of Supercov's Swift rewriter spends its time.
set -uo pipefail
swiftc --version; nproc
host=$(swiftc -print-target-info | jq -r .paths.runtimeResourcePath)/host
echo "host $host"; ls -la "$host" | head -60
find "$host" -name '*.swiftinterface' -o -name '*.swiftmodule' -type f | xargs ls -la | awk '{print $5,$9}'
W=$(mktemp -d); src="$PWD/runtime/swift/rewriter"; files=("$src"/*.swift); cd "$W"
grep -h '^import' "${files[@]}" | sort | uniq -c
mkdir light
for m in "$host"/*.swiftmodule; do [ -d "$m" ] || continue; for i in "$m"/*.swiftinterface; do case "$i" in *.private.swiftinterface|*'*'*) ;; *) mkdir -p "light/$(basename "$m")"; sed '/^\/\/ swift-module-flags:/s/ -O / -Onone /' "$i" > "light/$(basename "$m")/$(basename "$i")";; esac; done; done
find light -type f | xargs ls -la | awk '{print $5,$9}'
t() { local name="$1" from to st; shift; from=$(date +%s%N); "$@" > "$name.out" 2>&1; st=$?; to=$(date +%s%N); echo "RESULT $name $(((to-from)/1000000)) ms (exit $st)"; }
base=(-suppress-warnings -module-name SupercovRewriter -I "$host" -L "$host" -Xlinker -rpath -Xlinker "$host")
for r in 1 2 3; do
  rm -rf mc; mkdir mc
  t "now-cold-$r" swiftc -I light -Onone -wmo -module-cache-path mc "${base[@]}" -o r1 "${files[@]}"
  t "now-warm-$r" swiftc -I light -Onone -wmo -module-cache-path mc "${base[@]}" -o r1 "${files[@]}"
  t "threads-warm-$r" swiftc -I light -Onone -wmo -num-threads 4 -module-cache-path mc "${base[@]}" -o r1 "${files[@]}"
  t "files-warm-$r" swiftc -I light -Onone -j4 -module-cache-path mc "${base[@]}" -o r1 "${files[@]}"
  t "typecheck-warm-$r" swiftc -I light -typecheck -module-cache-path mc -module-name SupercovRewriter -I "$host" "${files[@]}"
  t "object-warm-$r" swiftc -I light -Onone -wmo -c -module-cache-path mc -module-name SupercovRewriter -I "$host" -o o.o "${files[@]}"
  rm -rf mo; mkdir mo
  t "own-cold-$r" swiftc -Onone -wmo -module-cache-path mo "${base[@]}" -o r2 "${files[@]}"
done
ls -laR mc | awk '{print $5,$9}' | sort -n | tail -12
printf 'import SwiftSyntax\n' > only.swift
rm -rf m2; mkdir m2; t "only-SwiftSyntax" swiftc -I light -typecheck -module-cache-path m2 -I "$host" only.swift
printf 'import SwiftParser\n' > only.swift
t "then-SwiftParser" swiftc -I light -typecheck -module-cache-path m2 -I "$host" only.swift
printf 'import Foundation\n' > only.swift
t "then-Foundation" swiftc -I light -typecheck -module-cache-path m2 -I "$host" only.swift
t "Foundation-again" swiftc -I light -typecheck -module-cache-path m2 -I "$host" only.swift
rm -rf m3; mkdir m3; t "stats" swiftc -I light -Onone -wmo -module-cache-path m3 "${base[@]}" -driver-time-compilation -Rmodule-interface-rebuild -o r1 "${files[@]}"; tail -40 stats.out
i=$(ls light/SwiftSyntax.swiftmodule/*.swiftinterface | head -1); wc "$i"; head -5 "$i"
grep -c '@inlinable' "$i"; grep -c 'public struct .*Syntax ' "$i"; grep -c 'func visit' "$i"
