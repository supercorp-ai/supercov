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
for v in plain sc; do edit $RUNNER_TEMP/$v 907; TRACE="strace -f -ttt -y -s 300 -o $RUNNER_TEMP/$v.tr"; run $v; TRACE=; done
python3 - <<'X'
import os,re,collections
for v in ("plain","sc"):
    L=[]
    for l in open(os.environ["RUNNER_TEMP"]+f"/{v}.tr",errors="replace"):
        m=re.match(r"(\d+) +([\d.]+) (.*)",l)
        if m: L.append((float(m[2]),m[1],m[3]))
    s=L[0][0]
    start=next(i for i,(t,p,x) in enumerate(L) if x.startswith("execve(") and '"test"' in x and "ENOENT" not in x and "/cargo" in x.split(",")[0] and (v=="plain" or "no-run" in x))
    end=next(i for i,(t,p,x) in enumerate(L) if i>start and x.startswith("execve(") and re.search(r'"--crate-name", "(url|unit)"',x))
    W=L[start:end]; print(f"-- {v}: cargo at {(L[start][0]-s)*1000:.0f}, first compiler at {(L[end][0]-s)*1000:.0f}, calls {len(W)}, pids {len(set(p for _,p,_ in W))}")
    c=collections.Counter(re.match(r"\w+",x)[0] for _,_,x in W if re.match(r"\w+",x)); print("  ",c.most_common(12))
    d=collections.Counter()
    for _,_,x in W:
        m=re.search(r'"([^"]*/[^"]*)"',x)
        if m: d["/".join(m[1].split("/")[:12])]+=1
    for k,n in d.most_common(25): print("   ",n,k)
    last=W[0]
    for w in W[1:]:
        if w[0]-last[0]>0.003: print(f"   gap {(last[0]-s)*1000:.0f} +{(w[0]-last[0])*1000:.0f}: {last[1]} {last[2][:170]} => {w[1]} {w[2][:120]}")
        last=w
    for t,p,x in W[::max(1,len(W)//60)]: print(f"   {(t-s)*1000:7.1f} {p} {x[:200]}")
X
