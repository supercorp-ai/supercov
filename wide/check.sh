#!/usr/bin/env bash
# check.sh <name>: a public project, built and tested plain, then measured:
#   coverage of everything it compiles; its tests, their number beside the
#   build's own reports and their lines beside JaCoCo's; the build that lists
#   its mutants; and the build with every mutant behind its switch.
# BIN holds supercov, zz_wide and JaCoCo's two jars. MODES picks the parts.
set -u
name=$1
(while sleep 60; do echo "MEMORY $(free -m | awk '/^Mem/{print $7}') MB free"; done) &
root=$(cd "$(dirname "$0")/.." && pwd)
BIN=$(cd "$BIN" && pwd)
MODES=${MODES:-tests mutants strong}
get() { node -e 'const p=require(process.argv[1]).find(p=>p.name===process.argv[2]);process.stdout.write(String(p[process.argv[3]]??""))' "$root/wide/projects.json" "$name" "$1"; }
jdk=JAVA_HOME_$(get jdk)_X64
export JAVA_HOME=${!jdk} PATH="${!jdk}/bin:$PATH"
export GRADLE_OPTS="-Dorg.gradle.daemon=true -Dorg.gradle.jvmargs=-Xmx5g"
read -r -a compile <<< "$(get run)"
read -r -a test <<< "$(get test)"
project=$RUNNER_TEMP/project
if [ "$name" = jcommander-change ]; then
  # The mutants of one change, with the build's own tests.
  git clone -q "https://github.com/$(get repo).git" "$project" && cd "$project" || exit 1
  git checkout -q b040c0fc699861d1f729ace7f245ad0b16cb89f3 || exit 1
  out=$root/out/$name; mkdir -p "$out"
  git diff --stat cdd8c57fa4285544ab1924c3dce8c7ad2f1a5d35 | tail -12
  git log --oneline cdd8c57fa4285544ab1924c3dce8c7ad2f1a5d35..HEAD | head
  started=$SECONDS
  timeout 1800 "$BIN/supercov" mutants --diff cdd8c57fa4285544ab1924c3dce8c7ad2f1a5d35 -- "${test[@]}" > "$out/mutants.log" 2>&1
  echo "RESULT $name mutants exit $? in $((SECONDS - started)) s"
  sed 's/\x1b\[[0-9;]*m//g' "$out/mutants.log" | tail -80
  exit 0
fi
git clone -q --depth 1 --branch "$(get ref)" "https://github.com/$(get repo).git" "$project" || exit 1
cd "$project"
rm -f .gitattributes
eval "$(get before)"
out=$root/out/$name; mkdir -p "$out"
say() { echo "RESULT $name $*"; }
clean() { sed 's/\x1b\[[0-9;]*m//g' "$1"; }
started=$SECONDS
timeout 1500 "${compile[@]}" > "$out/plain-compile.log" 2>&1
code=$?
if [ $code -ne 0 ]; then tail -40 "$out/plain-compile.log"; say plain-build-failed; exit 0; fi
say "plain compiled in $((SECONDS - started)) s"
# Again over what it built, as a measured run finds it: a failure here is the build's own.
timeout 1500 "${compile[@]}" > "$out/plain-again.log" 2>&1 || { say "plain-again exit $?"; grep -E 'ERROR|^e: ' "$out/plain-again.log" | head -8; }

# <label> <words…>: a run of the command under Supercov; sets `exit` and `log`
measure() {
  local label=$1; shift
  log=$out/$label.log; started=$SECONDS
  timeout 1800 "$BIN/supercov" -- "$@" > "$log" 2>&1
  exit=$?
  errors=$(python3 "$root/wide/errors.py" "$log" "$PWD" "$out/$label.errors")
  local built=failed; clean "$log" | grep -q 'BUILD SUCCESS' && built=succeeded
  say "$label build $built, exit $exit, $errors compile errors in $((SECONDS - started)) s"
  clean "$log" | grep -E "does not compile with Supercov's probes|could not parse" | cut -c1-300 | while read -r line; do say "$label LEFT-OUT $line"; done
  if [ $built = failed ]; then head -60 "$out/$label.errors"; [ "$errors" = 0 ] && clean "$log" | tail -60; fi
}

measure coverage "${compile[@]}"
if [[ " $MODES " == *" tests "* ]]; then
  includes=$(python3 "$root/wide/packages.py" .)
  rm -rf .supercov/workspaces # http4k includes every directory with a build file
  touch "$RUNNER_TEMP/plain"; started=$SECONDS
  # Apache RAT counts what the run before left in .supercov.
  if [ "$name" = caffeine ]; then
    timeout 1800 "${test[@]}" > "$out/plain-test.log" 2>&1
  else MAVEN_OPTS="-Drat.skip=true -Djacoco.skip=true" JAVA_TOOL_OPTIONS="-javaagent:$BIN/jacocoagent.jar=destfile=$RUNNER_TEMP/jacoco.exec,append=true,classdumpdir=$RUNNER_TEMP/classes,includes=$includes" \
    timeout 1800 "${test[@]}" > "$out/plain-test.log" 2>&1
  fi
  say "plain-test exit $?, $(python3 "$root/wide/tests.py" . "$RUNNER_TEMP/plain") in $((SECONDS - started)) s"
  sleep 1; touch "$RUNNER_TEMP/measured"
  measure test "${test[@]}"
  find . -name 'TEST-*.xml' -printf '%h\n' | sort | uniq -c | head -20; ls -la "$RUNNER_TEMP/plain" "$RUNNER_TEMP/measured"; find . -name 'TEST-*.xml' -printf '%t %p\n' | tail -4
  say "test reports $(python3 "$root/wide/tests.py" .supercov "$RUNNER_TEMP/measured" inside)"
  "$BIN/supercov" runs latest --json > "$out/latest.json" 2>> "$log"
  node -e 'const {data:d}=JSON.parse(require("fs").readFileSync(process.argv[1],"utf8"));const c=d.coverage;console.log("RESULT",process.argv[2],"recorded",d.tests,"tests",JSON.stringify(d.testOutcomes),"attribution",JSON.stringify(d.testAttribution),"lines",c.lines.covered+"/"+c.lines.total,"branches",c.branches.covered+"/"+c.branches.total,"conditions",c.coveredConditions+"/"+c.conditions,"files",d.sourceScope.included)' "$out/latest.json" "$name" || tail -20 "$log"
  "$BIN/supercov" runs report --format lcov > "$out/lcov.info" 2>> "$log"
  if [ -s "$RUNNER_TEMP/jacoco.exec" ] && [ -d "$RUNNER_TEMP/classes" ]; then
    java -jar "$BIN/jacococli.jar" report "$RUNNER_TEMP/jacoco.exec" --classfiles "$RUNNER_TEMP/classes" --xml "$out/jacoco.xml" > "$out/jacoco.log" 2>&1 || tail -5 "$out/jacoco.log"
    say "beside JaCoCo: $(python3 "$root/wide/jacoco.py" "$out/jacoco.xml" "$out/lcov.info" . "$out/lines.txt")"
  else say "JaCoCo wrote nothing"; fi
fi
if [[ " $MODES " == *" mutants "* ]]; then
  SUPERCOV_MUTANTS=1 measure mutants "${compile[@]}"
fi
if [[ " $MODES " == *" strong "* ]]; then
  log=$out/strong.log; started=$SECONDS
  timeout 2400 "$BIN/zz_wide" . "$RUNNER_TEMP/strong" "${compile[@]}" > "$log" 2> "$out/strong.err"
  cp "$RUNNER_TEMP"/strong/build-*.log "$out/" 2>/dev/null
  say "strong $(grep '^STRONG' "$log" | cut -d' ' -f2-) in $((SECONDS - started)) s"
  grep -v 'Picked up' "$out/strong.err" | tail -30
  grep '^UNREAD' "$log"
  grep '^REFUSED' "$log" | cut -c1-420 | head -40
fi
