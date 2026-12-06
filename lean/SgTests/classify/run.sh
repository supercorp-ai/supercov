#!/usr/bin/env bash
# Run supergateway's whole suite once with the classifier preloaded.
#   run.sh <supergateway checkout, built (npm ci && npm run build)> <out dir>
# Writes <out>/impure.jsonl (one line per test and kind of impure call) and <out>/impure.done.jsonl
# (one line per test body that ran, with whether it passed and its time).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$1"; out="$(mkdir -p "$2" && cd "$2" && pwd)"
rm -f "$out/impure.jsonl" "$out/impure.done.jsonl"
cd "$repo"
SG_CLASSIFY_LOG="$out/impure.jsonl" NODE_OPTIONS="--import $here/preload.mjs" \
  node --import tsx --test --test-concurrency=1 --test-timeout=120000 --experimental-test-module-mocks \
  --test-reporter=tap tests/*.test.ts > "$out/tap.txt" 2>&1 || true
grep -E '^# (tests|pass|fail|cancelled|skipped|duration_ms)' "$out/tap.txt" || true
