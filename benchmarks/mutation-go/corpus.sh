#!/usr/bin/env bash
# The Go mutation corpus: public modules pinned at a tag, run under Gremlins
# 0.6.0 (every test per mutant) and under Supercov's strong pass, for
# benchmarks/mutation-go/gremlins-compare.mjs to join.
#
#   go-mutation-corpus.sh clone <project> <dir>
#   go-mutation-corpus.sh gremlins <dir> <out>
#   go-mutation-corpus.sh supercov <dir> <out> <supercov binary>
#   go-mutation-corpus.sh both <dir> <out> <supercov binary> <rounds>
#
# Each run writes <out>/time.txt (wall seconds) and its log.
set -euo pipefail

command=$1
shift

case $command in
  clone)
    project=$1 dir=$2
    case $project in
      go-humanize) repo=dustin/go-humanize tag=v1.0.1 ;;
      btree) repo=google/btree tag=v1.1.3 ;;
      golang-lru) repo=hashicorp/golang-lru tag=v2.0.7 ;;
      uuid) repo=google/uuid tag=v1.6.0 ;;
      cast) repo=spf13/cast tag=v1.7.1 ;;
      *) echo "unknown project $project" >&2; exit 2 ;;
    esac
    git clone -q --depth 1 --branch "$tag" "https://github.com/$repo" "$dir"
    # Gremlins reads the module's name from go.mod's first line: a leading
    # comment (btree's licence) leaves every mutant NOT COVERED. Both tools
    # get the same go.mod.
    grep -v '^//' "$dir/go.mod" | sed '/./,$!d' > "$dir/go.mod.new"
    mv "$dir/go.mod.new" "$dir/go.mod"
    (cd "$dir" && go mod download)
    ;;
  gremlins)
    dir=$1 out=$2
    mkdir -p "$out"
    [ -x "$out/bin/gremlins" ] || GOBIN="$out/bin" go install github.com/go-gremlins/gremlins/cmd/gremlins@v0.6.0
    start=$(date +%s.%N)
    # -count=1: Gremlins sets each mutant's time limit from its coverage
    # run, and a cached one takes milliseconds, which timed out every mutant.
    (cd "$dir" && GOFLAGS=-count=1 "$out/bin/gremlins" unleash --silent \
      --integration --coverpkg ./... --timeout-coefficient 10 \
      --invert-assignments --invert-logical --invert-loopctrl --remove-self-assignments \
      --invert-bitwise --invert-bwassign \
      -o "$out/report.json" . > "$out/log.txt" 2>&1)
    echo "gremlins $(echo "$(date +%s.%N) - $start" | bc)" > "$out/time.txt"
    ;;
  supercov)
    dir=$1 out=$2 binary=$3
    mkdir -p "$out"
    chmod +x "$binary"
    start=$(date +%s.%N)
    (cd "$dir" && "$binary" mutants -- go test ./... > "$out/log.txt" 2>&1)
    echo "supercov $(echo "$(date +%s.%N) - $start" | bc)" > "$out/time.txt"
    (cd "$dir" && "$binary" runs latest --json > "$out/summary.json")
    cp -R "$dir/.supercov/runs" "$out/runs"
    find "$dir/.supercov/strong" -name 'results.jsonl*' -exec cp {} "$out/" \; || true
    ;;
  both)
    # The two tools in turns on one machine, the order swapped every round:
    # two jobs of one runner type can differ by more than the tools do. Each
    # run has a copy of the module and of Go's build cache, which holds the
    # suite built plain and measured but no mutant.
    dir=$1 out=$2 binary=$3 rounds=$4
    self=$(cd "$(dirname "$0")" && pwd)/$(basename "$0")
    work=$(mktemp -d)
    mkdir -p "$out/gremlins"
    GOBIN="$out/gremlins/bin" go install github.com/go-gremlins/gremlins/cmd/gremlins@v0.6.0
    export GOCACHE="$work/warm"
    (cd "$dir" && go test ./... && go test -cover -coverpkg ./... ./...) > "$out/warm-up.txt" 2>&1
    for tool in gremlins supercov; do
      mkdir -p "$out/$tool"
      : > "$out/$tool/times.txt"
    done
    for round in $(seq "$rounds"); do
      tools="gremlins supercov"
      [ $((round % 2)) = 0 ] && tools="supercov gremlins"
      for tool in $tools; do
        cp -R "$dir" "$work/module"
        cp -R "$work/warm" "$work/cache"
        # Keep the last checkout as before, and the reports of every pair.
        find "$out/$tool" -mindepth 1 -maxdepth 1 ! -name bin ! -name times.txt -exec rm -rf {} +
        GOCACHE="$work/cache" bash "$self" "$tool" "$work/module" "$out/$tool" "$binary"
        sed "s/$/ round $round/" "$out/$tool/time.txt" >> "$out/$tool/times.txt"
        # Go's module copies are read-only; the build cache is not.
        chmod -R u+w "$work/module" "$work/cache"
        rm -rf "${work:?}/module" "${work:?}/cache"
      done
      pair="$out/rounds/$round"
      mkdir -p "$pair"
      cp "$out/gremlins/report.json" "$pair/gremlins.json"
      cp "$out/supercov/summary.json" "$pair/summary.json"
      cp "$out/supercov/runs/"*/strong-mutation.json "$pair/supercov.json"
    done
    rm -rf "$out/gremlins/bin"
    cat "$out"/*/times.txt
    ;;
  probes)
    # What the value probes cost and what they spare: the measured run with
    # and without them, three times each, and the plan's unknown mutants and
    # candidate test runs from each.
    dir=$1 out=$2 binary=$3
    mkdir -p "$out"
    chmod +x "$binary"
    clock() { python3 -c 'import time; print(time.time())'; }
    # Round 1 starts with no .supercov at all: the type checker's helper is
    # built, and its facts asked. Later rounds keep .supercov/cache, as a
    # project's next run does: the helper is built, and the facts of the
    # same sources known. `probes-edited` changes a source first (a comment
    # at its end), so the facts are asked again.
    rm -rf "$dir/.supercov"
    edited=$(cd "$dir" && find . -name '*.go' ! -name '*_test.go' ! -path './.supercov/*' | sort | head -1)
    {
      for round in 1 2 3; do
        for mode in plain probes probes-edited; do
          [ "$round" = 1 ] && [ "$mode" = probes-edited ] && continue
          find "$dir/.supercov" -mindepth 1 -maxdepth 1 ! -name cache -exec rm -rf {} + 2>/dev/null || true
          [ "$mode" = probes-edited ] && printf '\n// edited %s\n' "$round" >> "$dir/$edited"
          log="$out/$round-$mode.log"
          start=$(clock)
          if [ "$mode" != plain ]; then
            (cd "$dir" && SUPERCOV_MUTANTS=1 "$binary" -- go test ./... > "$log" 2>&1)
          else
            (cd "$dir" && "$binary" -- go test ./... > "$log" 2>&1)
          fi
          end=$(clock)
          plan=$(cd "$dir" && "$binary" runs latest mutants test --plan --json 2>> "$log" | jq -ec '.summary // .data.summary')
          weak=$(cd "$dir" && "$binary" runs latest mutants --json --limit 1 2>> "$log" | jq -ec '.data.summary')
          # A failed query must not disappear inside a successful echo.
          jq -enc --arg mode "$mode" --argjson round "$round" --argjson seconds "$(python3 -c "print($end - $start)")" \
            --argjson plan "$plan" --argjson weak "$weak" '
              {round: $round, mode: $mode, seconds: $seconds, plan: $plan, weak: $weak}
              | if .plan.mutants > 0 and .plan.mutants == .weak.mutants and .plan.tests > 0 then . else error("missing or inconsistent mutation results") end'
        done
        start=$(clock)
        (cd "$dir" && go test -count=1 ./... > "$out/$round-go-test.log" 2>&1)
        echo "{\"round\": $round, \"mode\": \"go test\", \"seconds\": $(python3 -c "print($(clock) - $start)")}"
      done
    } > "$out/probes.jsonl"
    cat "$out/probes.jsonl"
    ;;
  *) echo "unknown command $command" >&2; exit 2 ;;
esac
