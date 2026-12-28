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
dotnet test $p -f $fw > /dev/null 2>&1; supercov -- dotnet test $p -f $fw > /dev/null 2>&1
echo "== plain"; bash "$work/laps.sh" $p $fw | grep LAP | sort -k2,2 -s
echo "== supercov"; supercov -- bash "$work/laps.sh" $p $fw 2>&1 | grep LAP | sort -k2,2 -s
echo "== nodes"; supercov -- bash -c "MSBUILDDISABLENODEREUSE=1 dotnet build $p -f $fw -v:n -clp:PerformanceSummary" 2>&1 | tail -60
nproc
