#!/bin/bash
export PATH="$PWD/bin:$PATH"; chmod +x bin/supercov; root="$PWD"; out="$PWD/field-out"; mkdir -p "$out"; work=$(mktemp -d)
while IFS='|' read -r name repo dir setup test <&3; do
  [ -z "$name" ] && continue
  echo "::group::$name"; cd "$work"; git clone -q --depth 1 --recurse-submodules --shallow-submodules "https://github.com/$repo" "$name" || continue
  cd "$name/$dir"
  timeout 900 bash -c "$setup" > "$out/$name.setup.log" 2>&1 < /dev/null
  timeout 1200 bash -c "supercov -- $test" > "$out/$name.supercov.log" 2>&1 < /dev/null
  node "$root/scratch/asserts.mjs" "$root" "$name" "$out" < /dev/null
  echo "::endgroup::"
done 3< "$1"
cat "$out"/*.summary.txt | tee -a "$GITHUB_STEP_SUMMARY"
