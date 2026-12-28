# Runs the app's failing tests again and again, with Supercov and without.
root=$(mktemp -d); repo=$PWD; sc=$repo/target/debug/supercov; bad=0
cp -R tests/fixtures/xcode-app/. "$root"; cd "$root"
printf '.supercov/\nout/\n' > .gitignore
git init -q; git add -A; git -c user.name=a -c user.email=a@example.com commit -qm app
at='xcodebuild test -scheme Shop -destination platform=macOS'
"$sc" -- $at > /dev/null 2>&1; echo "first $?"
"$sc" mutants -- $at > /dev/null 2>&1; echo "mutants $?"
for i in $(seq 1 45); do
  echo "Buy $i" > Shop/motto.txt
  "$sc" -- $at > "$root.out" 2> "$root.err"; code=$?
  echo "supercov $i: $code, $(wc -c < "$root.out") bytes"
  if [ $code != 65 ]; then
    bad=1; echo "--- out"; tail -40 "$root.out"; echo "--- err"; tail -40 "$root.err"
    log show --last 1m --style compact --predicate 'process == "xcodebuild" OR process == "supercov"' 2>/dev/null | tail -40
  fi
done
for i in $(seq 1 45); do
  echo "Buy $i again" > Shop/motto.txt
  $at -derivedDataPath out/plain > "$root.out" 2> "$root.err"; code=$?
  echo "plain $i: $code, $(wc -c < "$root.out") bytes"
  [ $code = 65 ] || { bad=1; tail -20 "$root.out" "$root.err"; }
done
exit $bad
