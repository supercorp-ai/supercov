#!/usr/bin/env bash
# Like run.sh, keeping the work directory, and printing what Lean said.
here=$(cd "$(dirname "$0")" && pwd)
out=$(KEEP=1 "$here/run.sh" "$@")
echo "$out" | grep -v '^work:'
w=$(echo "$out" | grep '^work:' | awk '{print $2}')
grep -v 'warning\|^\s*$\|^Consider\|^  \|^Note\|^Hint' "$w/lean.jsonl" | grep -v '^{' | head -5
tail -1 "$w/lean.err"
