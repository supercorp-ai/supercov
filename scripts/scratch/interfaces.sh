R=$PWD/runtime/swift/rewriter; T=$PWD/scripts/scratch/trim.py; H=$(swiftc -print-target-info | python3 -c 'import json,sys;print(json.load(sys.stdin)["paths"]["runtimeResourcePath"])')/host
B=$(mktemp -d); cd $B
t(){ n=$1; shift; /usr/bin/time -f "$n %e s, %U cpu" "$@" > out 2>&1; grep -E "error|cpu" out | head -8; }
F=x86_64-unknown-linux-gnu.swiftinterface
cat $H/SwiftSyntax.swiftmodule/$F > /dev/null
cat $H/*/*.swiftinterface > /dev/null
own(){ # how: every module's public interface in a directory of its own
  d=$B/m-$1; mkdir -p $d
  for m in SwiftSyntax SwiftParser SwiftIfConfig SwiftOperators SwiftDiagnostics SwiftBasicFormat SwiftParserDiagnostics SwiftSyntaxBuilder; do mkdir -p $d/$m.swiftmodule; python3 $T $H/$m.swiftmodule/$F $d/$m.swiftmodule/$F $1 > /dev/null; done
}
w(){ swiftc -Onone -wmo "$@" -suppress-warnings -module-name SupercovRewriter -I $H -L $H -Xlinker -rpath -Xlinker $H $R/*.swift; }
export -f w; export H R
one(){ n=$1; shift; t "$n" bash -c 'w "$@"' _ "$@"; }
one "warm up" -module-cache-path $B/x0 -o r0
for round in 1 2 3; do
  one "as it is" -module-cache-path $B/a$round -o ra
  for how in none onone unex,onone init,unex,onone init,unex,cast,struct,onone; do own $how; one "$how" -module-cache-path $B/$how$round -I $B/m-$how -o r-$how; done
  one "again" -module-cache-path $B/a$round -o ra
done
ls -la $B/onone1/*.swiftmodule | awk '{print $5,$9}'
cp -r $R $B/in; for r in ra r-none r-onone r-init,unex,cast,struct,onone; do ls -la $r | awk '{print $5}'; ./$r --help 2>&1 | head -2; done
