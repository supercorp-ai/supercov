set -e
sudo apt-get install -y -qq strace > /dev/null
o=$RUNNER_TEMP/out; b=$RUNNER_TEMP/bin; mkdir -p $o $b
gh run download 52407918900 --repo supercorp-ai/supercov -n supercov -D $b; chmod +x $b/*
cd $RUNNER_TEMP; git clone -q --depth 1 --branch 1.18.0 https://github.com/apple/swift-log log; cp -r log plain
(cd plain && swift test > $o/plain-first.txt 2>&1); (cd log && $b/supercov -- swift test > $o/sc-first.txt 2>&1)
(cd plain && swift test > /dev/null 2>&1); (cd log && $b/supercov -- swift test > /dev/null 2>&1)
t() { python3 - "$@" <<'P'
import subprocess,sys,time
d,n=sys.argv[1],sys.argv[2]; w=[]
for _ in range(9):
    a=time.perf_counter(); subprocess.run(sys.argv[3:],cwd=d,capture_output=True); w.append(time.perf_counter()-a)
print("RES",n,round(sorted(w)[4],3),[round(x,2) for x in w])
P
}
find log/.supercov/workspaces -maxdepth 3 | head -20
w=$(dirname $(find log/.supercov/workspaces -maxdepth 4 -name Package.swift | head -1)); echo RES workspace $w
t plain plain swift test
t plain plain-skip swift test --skip-build
t plain plain-skip-events swift test --skip-build --event-stream-output-path /tmp/e.jsonl --event-stream-version 0
t log supercov $b/supercov -- swift test
t $w workspace-skip swift test --skip-build
t $w workspace-skip-events swift test --skip-build --event-stream-output-path /tmp/e.jsonl --event-stream-version 0
for x in plain log; do c="swift test"; [ $x = plain ] && c="swift test --skip-build"; [ $x = log ] && c="$b/supercov -- swift test"
(cd $x && strace -f -tt -s 200 -e trace=execve,exit_group,clone,clone3,fork,vfork,unlink,rename -o $o/$x.strace $c > $o/$x.out 2>&1)
echo "RES == $x"; grep -aE "execve\(|exit_group" $o/$x.strace | grep -v ENOENT | cut -c1-330 | sed 's/^/RES /'; done
