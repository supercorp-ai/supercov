#!/bin/bash
work=$(mktemp -d); cd "$work"; git clone -q --depth 1 -b v15.0.0 https://github.com/LuckyPennySoftware/MediatR m; cd m
p=test/MediatR.Tests/MediatR.Tests.csproj
dotnet restore $p > /dev/null
t() { local l=$1; shift; local s=$(date +%s%N); "$@" > "$work/last" 2>&1; echo "$l $(( ($(date +%s%N)-s)/1000000 )) ms exit $?"; }
t warmup dotnet test $p -f net10.0; t warmup supercov -- dotnet test $p -f net10.0
for i in 1 2 3; do
  t "plain test" dotnet test $p -f net10.0
  t "plain build" dotnet build $p -f net10.0
  t "plain no-build" dotnet test $p -f net10.0 --no-build
  t "supercov test" supercov -- dotnet test $p -f net10.0
  t "supercov build+test" supercov -- bash -c "s=\$(date +%s%N); dotnet build $p -f net10.0 > /dev/null; echo built \$(( (\$(date +%s%N)-s)/1000000 )) ms; s=\$(date +%s%N); dotnet test $p -f net10.0 --no-build > /dev/null; echo tested \$(( (\$(date +%s%N)-s)/1000000 )) ms"
  grep -E "^(built|tested)" "$work/last"
done
trx='--logger trx;LogFileName=out.trx --results-directory'
t "plain trx" dotnet test $p -f net10.0 --logger "trx;LogFileName=out.trx" --results-directory "$work/a"
t "supercov trx" supercov -- dotnet test $p -f net10.0 --logger "trx;LogFileName=out.trx" --results-directory "$work/b"
python3 - "$work/a/out.trx" "$work/b/out.trx" <<'PY'
import re,sys
def read(p):
    s=open(p).read(); print(p, re.findall(r'<Times [^>]*>',s))
    out={}
    for m in re.finditer(r'<UnitTestResult ([^>]*)>',s):
        a=dict(re.findall(r'(\w+)="([^"]*)"',m[1])); h,mi,se=a.get('duration','0:0:0').split(':'); out[a['testName']]=(int(h)*3600+int(mi)*60+float(se))*1000
    return out
a,b=read(sys.argv[1]),read(sys.argv[2])
print('sum',round(sum(a.values())),round(sum(b.values())),len(a),len(b))
for n in sorted(a,key=lambda n:a[n]-b.get(n,0))[:25]: print(round(a[n]),round(b.get(n,0)),n[:120])
PY
