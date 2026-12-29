set -u
gh run download $(cat scripts/where/run) --repo supercorp-ai/supercov -n $(cat scripts/where/artifact) -D $RUNNER_TEMP/bin; find $RUNNER_TEMP/bin -type f | head
SC=$(find $RUNNER_TEMP/bin -type f -name supercov | head -1); chmod +x $SC; $SC --version
rustup toolchain list; nproc
cd $RUNNER_TEMP; export LOG=$RUNNER_TEMP/log; mkdir shim
REAL=$(rustup which cargo)
printf '#!/bin/bash\na=$(date +%%s%%N)\n%s "$@"; c=$?\necho "$a $(date +%%s%%N) cargo $*" >> $LOG\nexit $c\n' $REAL > shim/cargo
cat > shim/wrap <<'X'
#!/bin/bash
a=$(date +%s%N); "$@"; c=$?
n=$(printf '%s ' "$@" | grep -o 'crate-name [a-z_0-9]*' | tail -1); [ "$n" = "crate-name ___" ] && n="probe"; case "$*" in *" --test "*) n="$n TEST";; esac; case "$*" in *-vV*) n="version";; esac
echo "$a $(date +%s%N) rustc $n $(printf '%s ' "$@" | grep -o 'debuginfo=[0-9a-z]*\|incremental\|__supercov[a-z_]*' | sort -u | tr '\n' ' ')" >> $LOG
exit $c
X
chmod +x shim/*
for v in plain sc; do git clone -q --depth 1 --branch v2.5.4 https://github.com/servo/rust-url $v 2>/dev/null; done
run() { # variant round
  cd $RUNNER_TEMP/$1; export CARGO_INCREMENTAL=${INC:-}; [ -z "${INC:-}" ] && unset CARGO_INCREMENTAL
  if [ $1 = sc ]; then "$SC" -- cargo test --package url --tests > ../$1.out 2>&1; else cargo test --package url --tests > ../$1.out 2>&1; fi; }
say() { python3 - "$1" $2 $3 <<'X'
import os,sys
L=sorted(l.split(" ",3) for l in open(os.environ["LOG"]).read().splitlines()) if os.path.exists(os.environ["LOG"]) else []
s,e=int(sys.argv[2]),int(sys.argv[3]); print(f"-- {sys.argv[1]} total {(e-s)/1e6:.0f}")
for a,b,k,r in L: print(f"   {(int(a)-s)/1e6:6.0f} +{(int(b)-int(a))/1e6:5.0f} {k} {r[:150]}")
X
}
for v in plain sc; do run $v; run $v; tail -1 ../$v.out; done
echo "== without wrappers"
for r in 1 2 3 4; do for v in plain sc; do printf '\npub fn edited%s() -> i32 { 1 }\n' $r >> $RUNNER_TEMP/$v/url/src/parser.rs; a=$(date +%s%N); run $v; b=$(date +%s%N); echo "$v $(( (b-a)/1000000 )) $([ $v = sc ] && tail -1 ../sc.out)"; done; done
echo "== with wrappers"
export RUSTC_WRAPPER=$RUNNER_TEMP/shim/wrap PATH=$RUNNER_TEMP/shim:$PATH
for v in plain sc; do run $v; run $v; done
for r in 5 6 7; do for v in plain sc; do printf '\npub fn edited%s() -> i32 { 1 }\n' $r >> $RUNNER_TEMP/$v/url/src/parser.rs; rm -f $LOG; a=$(date +%s%N); run $v; b=$(date +%s%N); say $v $a $b;  [ $v = sc ] && tail -1 ../sc.out; done; done
echo "== passes"
unset RUSTC_WRAPPER
