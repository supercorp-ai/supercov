#!/bin/bash
# field.sh <language> <list>: each line "name|repo|dir|setup|test"
export PATH="$PWD/bin:$PATH"; chmod +x bin/supercov; export SUPERCOV_BINARY="$PWD/bin/supercov"; out="$PWD/field-out"; mkdir -p "$out"; work=$(mktemp -d); ver=5.3.0
supercov --version
echo "| project | plain | s | Supercov | s | again s | counted | mutants s | mutants |" > "$out/table.md"; echo "|---|---|---|---|---|---|---|---|---|" >> "$out/table.md"
while IFS='|' read -r name repo dir setup test <&3; do
  [ -z "$name" ] && continue
  echo "::group::$name"; cd "$work"; git clone -q --depth 1 --recurse-submodules --shallow-submodules "https://github.com/$repo" "$name" || { echo "| $name | clone failed |" >> "$out/table.md"; echo "::endgroup::"; continue; }
  cd "$name/$dir"; git rev-parse HEAD
  timeout 900 bash -c "$setup" > "$out/$name.setup.log" 2>&1 < /dev/null || { echo "setup failed"; tail -15 "$out/$name.setup.log"; }
  s=$(date +%s); timeout 900 bash -c "$test" > "$out/$name.plain.log" 2>&1 < /dev/null; p=$?; pt=$(( $(date +%s)-s ))
  s=$(date +%s); timeout 1200 bash -c "supercov -- $test" > "$out/$name.supercov.log" 2>&1 < /dev/null; c=$?; ct=$(( $(date +%s)-s ))
  s=$(date +%s); timeout 1200 bash -c "supercov -- $test" > "$out/$name.again.log" 2>&1 < /dev/null; at=$(( $(date +%s)-s ))
  n=$(grep -E "coverage: [0-9]+ test" "$out/$name.supercov.log" | tail -1 | sed 's/.*coverage: //')
  supercov runs latest > "$out/$name.report.log" 2>&1 < /dev/null; supercov runs latest gaps --limit 5 >> "$out/$name.report.log" 2>&1 < /dev/null
  s=$(date +%s); timeout 3300 bash -c "supercov mutants --budget 3000 -- $test" > "$out/$name.mutants.log" 2>&1 < /dev/null; mc=$?; mt=$(( $(date +%s)-s )); m=$(grep -aE "^(killed|survived|timeout|error|score|no-coverage|Mutants|Mutation)|[0-9]+ (killed|survived)" "$out/$name.mutants.log" | head -4 | tr '\n' ' ' | cut -c1-160)
  echo "| $name | $p | $pt | $c | $ct | $at | $n | $mc: $mt | $m |" | tee -a "$out/table.md"
  echo "--- plain"; tail -6 "$out/$name.plain.log"; echo "--- supercov"; tail -22 "$out/$name.supercov.log"; echo "--- report"; head -30 "$out/$name.report.log"
  git status --short | head -5
  echo "::endgroup::"
done 3< "$1"
cat "$out/table.md" | tee -a "$GITHUB_STEP_SUMMARY"
