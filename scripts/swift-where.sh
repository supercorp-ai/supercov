set -u
O=$RUNNER_TEMP/out; mkdir -p $O/out; cd scripts/rw; cp -r in $O/
H=$(swiftc -print-target-info | python3 -c "import json,sys;print(json.load(sys.stdin)['paths']['runtimeResourcePath'])")/host
for j in alone real; do sed "s#@/#$O/#g" $j.json > $O/$j.json; done
b(){ n=$1; shift; swiftc -wmo -suppress-warnings -module-name SupercovRewriter -I $H -L $H -Xlinker -rpath -Xlinker $H "$@" -o $O/$n 2>&1 | head -20 | sed 's/^/RES /'; }
b lap -Onone lap/*.swift; b lapO -O lap/*.swift
for n in lap lapO; do for j in alone real; do for i in 1 2 3; do s=$(date +%s%N); x=$($O/$n $O/$j.json $O/a.json 2>&1); e=$(date +%s%N); echo "RES $n $j $(( (e-s)/100000 ))/10ms $x"; done; done; done
