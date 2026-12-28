R=$PWD/runtime/swift/rewriter; H=$(swiftc -print-target-info | python3 -c 'import json,sys;print(json.load(sys.stdin)["paths"]["runtimeResourcePath"])')/host
ls -la $H | head -60; ls -laR $H/SwiftSyntax.swiftmodule $H/compiler 2>/dev/null | head -60; head -12 $H/SwiftSyntax.swiftmodule/*.swiftinterface | cut -c1-600
wc -c $H/*.swiftmodule/*.swiftinterface
grep -hE "^import" $R/*.swift | sort | uniq -c
B=$(mktemp -d); cd $B
t(){ n=$1; shift; /usr/bin/time -f "$n %e s, %U cpu, %S sys, %F faults" "$@" 2>&1 | tail -3; }
C="-suppress-warnings -module-name SupercovRewriter -I $H -L $H -Xlinker -rpath -Xlinker $H"
i=0; new(){ i=$((i+1)); echo "-module-cache-path $B/cache$i"; }
for x in 1 2; do t "whole, empty cache" swiftc -Onone -wmo $(new) $C -o r1 $R/*.swift; t "whole, that cache" swiftc -Onone -wmo -module-cache-path $B/cache$i $C -o r1 $R/*.swift; done
ls -laR $B/cache$i | grep -v pcm | head -40
printf 'import SwiftSyntax\nprint(1)' > a.swift; t "only SwiftSyntax" swiftc -Onone $(new) $C -c a.swift
printf 'import SwiftParser\nprint(1)' > b.swift; t "SwiftParser and it" swiftc -Onone $(new) $C -c b.swift
printf 'import SwiftSyntax\nimport SwiftParser\nimport SwiftOperators\nprint(1)' > c.swift; t "with operators" swiftc -Onone $(new) $C -c c.swift
t "skip bodies" swiftc -Onone -wmo $(new) $C -Xfrontend -experimental-skip-all-function-bodies -emit-module -o m.swiftmodule c.swift
F=$(ls $H/SwiftSyntax.swiftmodule/*.swiftinterface | head -1)
t "stats" swiftc -frontend -compile-module-from-interface $F -I $H -module-cache-path $B/cs -o S.swiftmodule -module-name SwiftSyntax -trace-stats-events -stats-output-dir $B 2>&1 | tail -3
A=$(grep -m1 swift-module-flags: $F | cut -d: -f2-)
echo "flags $A"
for extra in "" "-experimental-skip-non-inlinable-function-bodies" "-experimental-skip-all-function-bodies" "-disable-sil-perf-optzns" "-disable-objc-attr-requires-foundation-module -downgrade-typecheck-interface-error"; do t "interface [$extra]" swiftc -frontend -compile-module-from-interface $F -I $H -module-cache-path $B/cs$RANDOM -o S.swiftmodule -module-name SwiftSyntax $extra; done
