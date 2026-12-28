R=$PWD/runtime/swift/rewriter; T=$PWD/scripts/scratch/trim.py; H=$(swiftc -print-target-info | python3 -c 'import json,sys;print(json.load(sys.stdin)["paths"]["runtimeResourcePath"])')/host
B=$(mktemp -d); cd $B
t(){ n=$1; shift; /usr/bin/time -f "$n %e s, %U cpu" "$@" > out 2>&1; grep -E "error|cpu" out | head -8; }
F=x86_64-unknown-linux-gnu.swiftinterface
cat $H/SwiftSyntax.swiftmodule/$F > /dev/null
for how in none onone init,onone init,unex,onone init,unex,rewriter,onone init,unex,rewriter,cast,struct,onone init,unex,rewriter,cast,struct,dep,onone; do
  d=$B/m-$how; mkdir -p $d/SwiftSyntax.swiftmodule stats-$how
  python3 $T $H/SwiftSyntax.swiftmodule/$F $d/SwiftSyntax.swiftmodule/$F $how
  t "  interface" swiftc -frontend -compile-module-from-interface $d/SwiftSyntax.swiftmodule/$F -module-cache-path $B/c-$how -o S-$how.swiftmodule -module-name SwiftSyntax -stats-output-dir stats-$how
  python3 - stats-$how <<'P'
import json,glob,sys
for f in glob.glob(sys.argv[1]+'/*.json'):
    d=json.load(open(f)); x=sorted(((v,k) for k,v in d.items() if k.startswith('time.') and k.endswith('.wall') ),reverse=True)[:9]
    print('   ',' '.join(f"{k[5:-5].replace('swift.','')}={v:.2f}" for v,k in x))
P
  t "  rewriter whole" swiftc -Onone -wmo -module-cache-path $B/w-$how -suppress-warnings -module-name SupercovRewriter -I $d -I $H -L $H -Xlinker -rpath -Xlinker $H -o r-$how $R/*.swift
  t "  rewriter again" swiftc -Onone -wmo -module-cache-path $B/w-$how -suppress-warnings -module-name SupercovRewriter -I $d -I $H -L $H -Xlinker -rpath -Xlinker $H -o r-$how $R/*.swift
  ls -la w-$how/*.swiftmodule | awk '{print "      ",$5,$9}' | sed 's/w-[^/]*\///'
done
