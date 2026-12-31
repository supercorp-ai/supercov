#!/usr/bin/env bash
# Times cargo-mutants and Supercov over one whole crate in turns on one
# machine, the order swapped every round: two jobs of one runner type can
# differ by more than the tools do. Every run starts from a fresh checkout
# with nothing built; the crates it needs are downloaded before.
#   paired.sh <crate> <supercov> <out> <rounds>
# JOBS mutants at once by either tool. Writes times.jsonl and agreement.json.
set -euo pipefail
crate=$1 supercov=$(realpath "$2") out=$3 rounds=$4
here=$(cd "$(dirname "$0")" && pwd)
field() { python3 -c 'import json,sys; c=[c for c in json.load(open(sys.argv[1]))["crates"] if c["name"]==sys.argv[2]][0]; print(c.get(sys.argv[3], ""))' "$here/corpus.json" "$crate" "$1"; }
mkdir -p "$out"
out=$(realpath "$out")
work=$(mktemp -d)
git clone -q --depth 1 --branch "$(field tag)" "$(field repo)" "$work/clean"
(cd "$work/clean" && cargo fetch -q)
read -r -a arguments <<< "$(field cargoMutantsArgs)"
read -r -a test <<< "$(field test)"
for round in $(seq "$rounds"); do
  tools="cargo-mutants supercov"
  [ $((round % 2)) = 0 ] && tools="supercov cargo-mutants"
  for tool in $tools; do
    cp -R "$work/clean" "$work/project"
    log=$out/$tool-$round
    mkdir -p "$log"
    cd "$work/project"
    status=0
    start=$(date +%s.%N)
    if [ "$tool" = cargo-mutants ]; then
      # Under 10 GiB of address space, as in the corpus run: a mutant that
      # allocates without end fails its test, not the machine.
      (ulimit -v $((10 * 1024 * 1024)); cargo mutants -j "$JOBS" --no-shuffle ${arguments[@]+"${arguments[@]}"} --output "$log") > "$log/log.txt" 2>&1 || status=$?
    else
      SUPERCOV_STRONG_JOBS="$JOBS" "$supercov" mutants --json -- "${test[@]}" > "$log/strong.json" 2> "$log/log.txt" || status=$?
    fi
    end=$(date +%s.%N)
    echo "{\"tool\":\"$tool\",\"round\":$round,\"seconds\":$(echo "$end - $start" | bc),\"exit\":$status}" | tee -a "$out/times.jsonl"
    tail -3 "$log/log.txt"
    if [ "$tool" = supercov ] && [ "$status" = 0 ]; then
      # Capture the per-mutant verdicts after stopping the clock.
      "$supercov" runs latest mutants --format jsonl --output "$log/mutants.jsonl"
    fi
    cd "$work"
    rm -rf "${work:?}/project"
  done
done
node "$here/paired.mjs" "$out" "$rounds"
