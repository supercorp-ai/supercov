set -u
gh run download $(cat scripts/where/run) --repo supercorp-ai/supercov -n $(cat scripts/where/artifact) -D $RUNNER_TEMP/bin; find $RUNNER_TEMP/bin -type f | head
SC=$(find $RUNNER_TEMP/bin -type f -name supercov | head -1); chmod +x $SC; $SC --version
rustup toolchain list; nproc
cd $RUNNER_TEMP; export LOG=$RUNNER_TEMP/log; mkdir shim
sudo apt-get install -y -qq strace >/dev/null 2>&1
for v in plain sc; do git clone -q --depth 1 --branch v2.5.4 https://github.com/servo/rust-url $v 2>/dev/null; done
export CARGO_INCREMENTAL=1
run() { cd $RUNNER_TEMP/$1; if [ $1 = sc ]; then $TRACE "$SC" -- cargo test --package url --tests > ../$1.out 2>&1; else $TRACE cargo test --package url --tests > ../$1.out 2>&1; fi; }
edit() { python3 - $1 $2 <<'X'
import sys,re
p=sys.argv[1]+"/url/src/parser.rs"; s=re.sub(r"\n#\[allow\(dead_code\)\]\nfn supercov_edited[\s\S]*","",open(p).read())
open(p,"w").write(s+"\n#[allow(dead_code)]\nfn supercov_edited() -> u32 {\n    %s\n}\n"%sys.argv[2])
X
}
TRACE=
for v in plain sc; do run $v; run $v; tail -1 ../$v.out; done
echo "== alone"
for r in 1 2 3 4 5; do for v in plain sc; do edit $RUNNER_TEMP/$v 90$r; a=$(date +%s%N); run $v; b=$(date +%s%N); echo "$v $(( (b-a)/1000000 )) $([ $v = sc ] && tail -1 ../sc.out)"; done; done
echo "== traced"
for r in 6 7 8; do for v in plain sc; do edit $RUNNER_TEMP/$v 90$r; TRACE="strace -f --seccomp-bpf -ttt -s 3000 -e trace=execve,exit_group -o $RUNNER_TEMP/$v.tr"; run $v; TRACE=; python3 - $v <<'X'
import os,re,sys
v=sys.argv[1]; P={}; O=[]
for l in open(os.environ["RUNNER_TEMP"]+f"/{v}.tr",errors="replace"):
    m=re.match(r"(\d+) ([\d.]+) (.*)",l)
    if not m: continue
    p,t,x=m[1],float(m[2]),m[3]
    O.append(t)
    if x.startswith("execve(") and "ENOENT" not in x: P.setdefault(p,[t,None,""]); P[p][2]=x
    if x.startswith("+++") and p in P: P[p][1]=t
s=min(O); print(f"-- {v} total {(max(O)-s)*1000:.0f}")
for p,(a,b,x) in sorted(P.items(),key=lambda i:i[1][0]):
    A=re.findall(r'"((?:[^"\\]|\\.)*)"',x); n=A[0].split("/")[-1]; r=" ".join(A[2:])
    if n=="rustc":
        c=re.search(r"--crate-name (\S+)",r); r=(c[1] if c else r[:60])+(" TEST" if " --test " in r else "")+" "+" ".join(re.findall(r"debuginfo=\w+|incremental|supercov\w*",r)[:4])
    d=((b or max(O))-a)*1000
    if d>4: print(f"   {(a-s)*1000:6.0f} +{d:5.0f} {n} {r[:130]}")
X
done; done; tail -1 $RUNNER_TEMP/sc.out
