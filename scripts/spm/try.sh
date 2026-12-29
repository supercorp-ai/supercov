# try.sh <workdir>: runs it and says what differs from the environment SwiftPM had
set -e
d=$1; here=$(cd $(dirname $0); pwd); bash $here/make.sh $d/p; cd $d/p; mkdir -p $d/out; export OUT=$d/out
swift test > $d/first.txt 2>&1 || { tail -20 $d/first.txt; exit 1; }
find $d/out -name '*.start' -delete
swift test > $d/o.txt 2> $d/e.txt
env > $d/env.txt
echo "== stdout"; cat $d/o.txt; echo "== stderr"; cat $d/e.txt
for f in $(ls -tr $d/out/*.start); do echo "== $f"; grep -E '^(ppid|arg)' $f; echo "-- added or changed"; grep '^env ' $f | sed 's/^env //' | grep -vxFf $d/env.txt | cut -c1-200 || true; echo "-- gone"; grep '^env ' $f | sed 's/^env //' > $d/one.txt; grep -vxFf $d/one.txt $d/env.txt | cut -d= -f1 || true; done
