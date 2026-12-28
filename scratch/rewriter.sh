set -x
nproc
host=$(swiftc -print-target-info | node -e 'const i=JSON.parse(require("fs").readFileSync(0));console.log(i.paths.runtimeResourcePath+"/host")')
R="$PWD/runtime/swift/rewriter"
npm i -g supercov@5.3.0
b(){ name=$1; shift; mkdir -p /tmp/b/$name; ( cd /tmp/b/$name; echo "== compile $name"; time swiftc "$@" -suppress-warnings -module-name SupercovRewriter -I "$host" -L "$host" -Xlinker -rpath -Xlinker "$host" -o rewriter "$R"/*.swift ); }
for n in 1 2; do
b O -O -wmo
b none -Onone
b nonewmo -Onone -wmo
b Oj -O -wmo -num-threads 4
b Oinc -O -j4
b nonebatch -Onone -enable-batch-mode -j4
b size -Osize -wmo
done
cd /tmp; for r in jpsim/Yams scinfu/SwiftSoup apple/swift-collections; do n=$(basename $r); git clone -q --depth 1 https://github.com/$r $n; (cd $n; supercov -- swift build --build-tests > /tmp/$n.log 2>&1; supercov -- swift test > /tmp/$n.log 2>&1; grep timings /tmp/$n.log
 j=$(find .supercov ~/.supercov ~/.cache -name job.json 2>/dev/null | head -1); echo "job $j $(wc -c < $j)"; find .supercov ~ -name answer.json 2>/dev/null | head -3
 for m in O none nonewmo Oinc size; do echo "== run $m $n"; for i in 1 2 3; do git -C . status >/dev/null; ( time /tmp/b/$m/rewriter "$j" /tmp/answer.$m.json ) 2>&1 | grep real; done; md5sum /tmp/answer.$m.json; done ); done
