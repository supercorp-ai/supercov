#!/usr/bin/env bash
# Builds the prototype's rewriter into ./tools.
set -euxo pipefail
root="$PWD"
mkdir -p tools
cd swift/tool
start=$SECONDS
swift build -c release --product scswift --static-swift-stdlib
echo "scswift built in $((SECONDS - start)) s"
cp "$(swift build -c release --show-bin-path)/scswift" "$root/tools/scswift"
strip -o "$root/tools/scswift.stripped" "$root/tools/scswift"
gzip -9 -k -f "$root/tools/scswift.stripped"
ls -la "$root/tools"
