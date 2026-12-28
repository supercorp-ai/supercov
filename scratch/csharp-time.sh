#!/bin/bash
work=$(mktemp -d); cd "$work"
IFS='|' read -r repo ref p fw edit <<< "$1"
git clone -q --depth 1 -b $ref https://github.com/$repo m; cd m
dotnet restore $p > /dev/null
cat > "$work/parts.sh" <<'IN'
p=$1; fw=$2; who=$3
n() { date +%s%N; }
a=$(n); dotnet build $p -f $fw > /dev/null; b=$(n); dotnet test $p -f $fw --no-build --logger "console;verbosity=normal" > /tmp/said; c=$(n)
echo "LAP $who build $(( (b-a)/1000000 )) test $(( (c-b)/1000000 )) said $(grep -oE 'Total time: .*' /tmp/said)" >> /tmp/laps
IN
s() { bash "$work/parts.sh" $p $fw $1; }
s first-plain; supercov -- bash "$work/parts.sh" $p $fw first-supercov 2>&1 | tail -3
for i in 1 2 3 4 5 6; do s plain; supercov -- bash "$work/parts.sh" $p $fw supercov > /dev/null 2>&1; done
sort -s -k2,2 /tmp/laps
# What the test process itself takes, over and over.
strace -V > /dev/null 2>&1 || sudo apt-get install -y -qq strace > /dev/null
cat > "$work/trace.sh" <<'IN'
strace -f -qq -tt -e trace=execve,exit_group -o /tmp/trace-$3 dotnet test $1 -f $2 --no-build > /dev/null
IN
bash "$work/trace.sh" $p $fw plain; supercov -- bash "$work/trace.sh" $p $fw supercov > /dev/null 2>&1
for w in plain supercov; do echo "== $w"; grep -E "execve.* = 0|exit_group" /tmp/trace-$w | cut -c1-210; done
ls -la $(find .supercov/workspaces -path '*bin*' -name 'MediatR*.dll' -o -path '*bin*' -iname '*supercov*' | head -20); find . -path ./.supercov -prune -o -path '*bin*' -name 'MediatR*.dll' -print | xargs ls -la
