#!/usr/bin/env bash
# The mutation tools the trial measures, at pinned versions, into ./tools.
# Muter: main, because release 17 (2026-11-25) does not build on Linux.
set -euxo pipefail
muter=c2125526f0560e35a26f64f118b378ecec387222
xcmutate=0.22.0
root="$PWD"
mkdir -p tools
apt-get update -qq && apt-get install -y -qq curl > /dev/null
build="$(mktemp -d)"
cd "$build"
git init -q muter && cd muter
git remote add origin https://github.com/muter-mutation-testing/muter.git
git fetch -q --depth 1 origin "$muter" && git checkout -q FETCH_HEAD
start=$SECONDS
swift build -c release --product muter
echo "muter built in $((SECONDS - start)) s" | tee "$root/tools/muter-build.txt"
cp "$(swift build -c release --show-bin-path)/muter" "$root/tools/muter"
cd "$build"
name="xcmutate-$xcmutate-linux-x86_64-swift6.4"
base="https://github.com/RyoHirota68/xcmutate/releases/download/v$xcmutate"
curl -fsSLO "$base/$name.tar.gz"
curl -fsSLO "$base/$name.tar.gz.sha256"
sha256sum -c "$name.tar.gz.sha256"
tar -xzf "$name.tar.gz"
cp "$name/xcmutate" "$root/tools/xcmutate"
"$root/tools/xcmutate" --version
