#!/bin/bash
work=$(mktemp -d); cd "$work"
IFS='|' read -r repo ref p fw edit <<< "$1"
git clone -q --depth 1 -b $ref https://github.com/$repo m; cd m
dotnet restore $p > /dev/null
c="dotnet test $p -f $fw"
$c > /dev/null 2>&1; $c > /dev/null 2>&1; supercov -- $c > /dev/null 2>&1; supercov -- $c > /dev/null 2>&1
echo "== plain"; dotnet build $p -f $fw -v:d > /tmp/plain; grep -nE 'Building target "|Input file|is newer|missing|Output file|Skipping target "CoreCompile|Target "CoreCompile' /tmp/plain | cut -c1-330 | grep -A2 -B1 -E 'CoreCompile|newer|does not exist' | head -60
echo "== supercov"; supercov -- sh -c "dotnet build $p -f $fw -v:d > /tmp/sup; $c --no-build" > /dev/null 2>&1; grep -nE 'Building target "|Input file|is newer|missing|Output file|Skipping target "CoreCompile|Target "CoreCompile' /tmp/sup | cut -c1-330 | grep -A2 -B1 -E 'CoreCompile|newer|does not exist' | head -60
sleep 1; a=$(find . -path '*obj*' -name '*.dll' | xargs sha256sum); supercov -- $c > /dev/null 2>&1; b=$(find . -path '*obj*' -name '*.dll' | xargs sha256sum); diff <(echo "$a") <(echo "$b") && echo SAME DLLS
find . -newermt '-60 seconds' -path '*obj*' -type f | head -30
