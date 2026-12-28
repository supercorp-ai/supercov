R=$PWD/runtime/swift/rewriter; H=$(swiftc -print-target-info | python3 -c 'import json,sys;print(json.load(sys.stdin)["paths"]["runtimeResourcePath"])')/host
B=$(mktemp -d); cd $B
C="-suppress-warnings -module-name SupercovRewriter -I $H -L $H -Xlinker -rpath -Xlinker $H"
t(){ n=$1; shift; for i in 1 2 3; do /usr/bin/time -f "$n %e s, %U cpu" "$@" 2>&1 | tail -1; done; }
t wmo swiftc -Onone -wmo $C -o r1 $R/*.swift
t j4 swiftc -Onone -j4 $C -o r2 $R/*.swift
t wmo-threads swiftc -Onone -wmo -num-threads 4 $C -o r3 $R/*.swift
t wmo-lld swiftc -Onone -wmo -use-ld=lld $C -o r4 $R/*.swift
t wmo-noopt-sil swiftc -Onone -wmo -enforce-exclusivity=unchecked -Xfrontend -disable-sil-perf-optzns $C -o r5 $R/*.swift
t typecheck swiftc -typecheck -wmo $C $R/*.swift
echo 'import SwiftSyntax
import SwiftParser
print(1)' > one.swift; t imports swiftc -Onone $C -o one one.swift
P=/home/runner/work/supercov/supercov/s1; W=$(ls -d $P/.supercov/workspaces/workspace/*/ | head -1); O=$W/.supercov-swift
I="-I $O/Runtime/include"
t probes swiftc -Onone -parse-as-library -enable-experimental-feature BuiltinModule -module-name SupercovProbes $I -c $O/Probes/SupercovProbes.swift
t tests swiftc -Onone -parse-as-library -module-name SupercovTests $I -c $O/Tests/SupercovTests.swift
echo 'import Foundation' > f.swift; t import-foundation swiftc -Onone -parse-as-library -c f.swift
echo 'import XCTest' > x.swift; t import-xctest swiftc -Onone -parse-as-library -c x.swift
echo 'import Testing' > g.swift; t import-testing swiftc -Onone -parse-as-library -c g.swift
echo 'let a = 1' > n.swift; t import-nothing swiftc -Onone -parse-as-library -c n.swift
