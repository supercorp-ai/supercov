set -x
nproc
host=$(swiftc -print-target-info | node -e 'const i=JSON.parse(require("fs").readFileSync(0));console.log(i.paths.runtimeResourcePath+"/host")')
R="$PWD/runtime/swift/rewriter"
npm i -g supercov@5.3.0
b(){ name=$1; shift; mkdir -p /tmp/b/$name; ( cd /tmp/b/$name; echo "== compile $name"; time swiftc "$@" -suppress-warnings -module-name SupercovRewriter -I "$host" -L "$host" -Xlinker -rpath -Xlinker "$host" -o rewriter "$R"/*.swift ); }
b O -O -wmo
b none -Onone -wmo
cd /tmp; for r in jpsim/Yams scinfu/SwiftSoup apple/swift-collections apple/swift-nio; do n=$(basename $r); git clone -q --depth 1 https://github.com/$r $n; (cd $n
 supercov -- swift build --build-tests > /tmp/$n.log 2>&1
 f=$(git ls-files 'Sources/*.swift' | xargs wc -c | sort -n | grep -v total | tail -3 | head -1 | awk '{print $2}'); echo "// edited" >> $f; echo "== edited $n $f"
 supercov -- swift build --build-tests > /tmp/$n.log 2>&1; grep timings /tmp/$n.log
 j=$(find .supercov -name job.json | head -1)
 node -e 'const j=JSON.parse(require("fs").readFileSync(process.argv[1]));console.log("== job files",j.files.length,"others",j.others.length,"tests",j.tests.length)' $j
 for i in 1 2 3; do for m in O none; do echo "== run $m $n"; ( time /tmp/b/$m/rewriter "$j" /tmp/answer.$m.json ) 2>&1 | grep real; done; done ); done
