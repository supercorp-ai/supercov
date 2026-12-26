#!/usr/bin/env bash
# check.sh <name>: compiles a project's sources plain, then as each tool of
# TOOLS ("label=binary ...") instruments them, for coverage and with mutants
# listed, and prints every compile error beside the line it was written as.
set -u
name=$1
root=$(cd "$(dirname "$0")/.." && pwd)
get() { node -e 'const p=require(process.argv[1]).find(p=>p.name===process.argv[2]);process.stdout.write(String(p[process.argv[3]]))' "$root/wide/projects.json" "$name" "$1"; }
jdk=JAVA_HOME_$(get jdk)_X64
export JAVA_HOME=${!jdk} PATH="${!jdk}/bin:$PATH"
export GRADLE_OPTS="-Dorg.gradle.daemon=true -Dorg.gradle.jvmargs=-Xmx5g"
read -r -a command <<< "$(get run)"
git clone -q --depth 1 --branch "$(get ref)" "https://github.com/$(get repo).git" "$RUNNER_TEMP/project" || exit 1
cd "$RUNNER_TEMP/project"
rm -f .gitattributes
out=$root/out/$name; mkdir -p "$out"
started=$SECONDS
timeout 1200 "${command[@]}" > "$out/plain.log" 2>&1
code=$?
echo "PLAIN $name exit $code in $((SECONDS - started)) s"
if [ $code -ne 0 ]; then tail -40 "$out/plain.log"; echo "RESULT $name plain-build-failed"; exit 0; fi
grep -rhoE "kotlin[^\"' ]*[\"' :=>(]+[12]\.[0-9]+\.[0-9]+" --include=*.toml --include=*.gradle --include=*.kts --include=pom.xml --include=gradle.properties . 2>/dev/null | sort | uniq -c | sort -rn | head -4 | sed 's/^/KOTLIN /'
for tool in $TOOLS; do
  label=${tool%%=*}; binary=${tool#*=}
  for mode in coverage mutants; do
    rm -rf .supercov
    log=$out/$label-$mode.log
    started=$SECONDS
    if [ $mode = mutants ]; then export SUPERCOV_MUTANTS=1; else unset SUPERCOV_MUTANTS; fi
    timeout 1500 "$binary" -- "${command[@]}" > "$log" 2>&1
    ok=failed; grep -qE 'BUILD SUCCESS' "$log" && ok=compiled
    errors=$(python3 "$root/wide/errors.py" "$log" "$PWD" "$out/$label-$mode.errors")
    echo "RESULT $name $label $mode $ok $errors errors in $((SECONDS - started)) s"
    if [ $ok = failed ]; then head -60 "$out/$label-$mode.errors"; [ "$errors" = 0 ] && tail -40 "$log"; fi
  done
done
