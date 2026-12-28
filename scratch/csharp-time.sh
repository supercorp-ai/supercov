#!/bin/bash
work=$(mktemp -d); cd "$work"
IFS='|' read -r repo ref p fw edit <<< "$1"
git clone -q --depth 1 -b $ref https://github.com/$repo m; cd m
dotnet restore $p > /dev/null
cat > "$work/laps.sh" <<'IN'
p=$1; fw=$2
lap() { local l=$1; shift; local s=$(date +%s%N); "$@" > /dev/null 2>&1; echo "LAP $l $(( ($(date +%s%N)-s)/1000000 )) exit $?"; }
for i in 1 2 3 4; do
lap default dotnet build $p -f $fw
lap noreuse env MSBUILDDISABLENODEREUSE=1 dotnet build $p -f $fw
lap noreuse-m1 env MSBUILDDISABLENODEREUSE=1 dotnet build $p -f $fw -m:1
lap reuse-own env MSBUILDDISABLENODEREUSE=0 MSBUILDNODEHANDSHAKESALT=own dotnet build $p -f $fw
lap noreuse-norestore env MSBUILDDISABLENODEREUSE=1 dotnet build $p -f $fw --no-restore
lap m1-norestore env MSBUILDDISABLENODEREUSE=1 dotnet build $p -f $fw -m:1 --no-restore
done
IN
r() { local l=$1; shift; echo "// $RANDOM$RANDOM" >> $edit; local s=$(date +%s%N); "$@" > /dev/null 2>&1; echo "LAP $l $(( ($(date +%s%N)-s)/1000000 )) exit $?"; }
u() { local l=$1; shift; local s=$(date +%s%N); "$@" > /dev/null 2>&1; echo "LAP $l $(( ($(date +%s%N)-s)/1000000 )) exit $?"; }
c="dotnet test $p -f $fw"; one="$c -m:1 --no-restore"
$c > /dev/null 2>&1; supercov -- $c > /dev/null 2>&1; supercov -- $one > /dev/null 2>&1
for i in 1 2 3 4 5; do
r edited-plain $c; r edited-supercov supercov -- $c; r edited-supercov-m1 supercov -- $c -m:1; r edited-supercov-m1-norestore supercov -- $one
u warm-plain $c; supercov -- $c > /dev/null 2>&1; u warm-supercov supercov -- $c; u warm-supercov-m1 supercov -- $c -m:1; u warm-supercov-m1-norestore supercov -- $one
done | sort -k2,2 -s
