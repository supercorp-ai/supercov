#!/usr/bin/env bash
# Measures one corpus project with Supercov and runs its strong pass, timing
# each step; copies the run's mutants and verdicts to <out>. With `values`
# the run records its mutants' values (SUPERCOV_MUTANTS=1), and the plan
# decides more of them without running anything.
#   run-supercov.sh <project> <dir> <runner: pytest|unittest> <supercov> <out> [values]
# LAUNCHER starts pytest another way than `python -m pytest`: `script` (the
# environment's `pytest` script), `uv` (`uv run --active --no-sync pytest`)
# or `poetry` (`poetry run pytest`, in the environment as Poetry finds it
# active).
set -uo pipefail
project=$1
dir=$(cd "$2" && pwd)
runner=$3
supercov=$4
out=$5
mkdir -p "$out"
out=$(cd "$out" && pwd)
cd "$dir/src"
rm -rf .supercov
export PATH="$dir/.venv/bin:$PATH"
# The same sources mutmut mutates: what `mutmut-config.sh` names.
case "$project" in
  python-slugify) export SUPERCOV_SOURCE_ROOTS=slugify ;;
  cachetools) export SUPERCOV_SOURCE_ROOTS=src/cachetools ;;
  parse) export SUPERCOV_SOURCE_ROOTS=parse ;;
  humanize) export SUPERCOV_SOURCE_ROOTS=src/humanize ;;
  markupsafe) export SUPERCOV_SOURCE_ROOTS=src/markupsafe ;;
  semver) export SUPERCOV_SOURCE_ROOTS=src/semver ;;
esac
export VIRTUAL_ENV="$dir/.venv"
case "$runner:${LAUNCHER:-}" in
  pytest:) command=(python -m pytest -p no:cacheprovider) ;;
  pytest:script) command=(pytest -p no:cacheprovider) ;;
  pytest:uv) command=(uv run --active --no-sync pytest -p no:cacheprovider) ;;
  pytest:poetry)
    command=(poetry run pytest -p no:cacheprovider)
    # semver's version is dynamic (setuptools-scm), which Poetry 2 refuses
    # in package mode: Poetry runs from a project of its own that only
    # names no package, in the same active environment, from the same
    # directory.
    if [ "$project" = semver ]; then
      shim="$dir/poetry-shim"
      mkdir -p "$shim"
      printf '[project]\nname = "shim"\nversion = "0"\n\n[tool.poetry]\npackage-mode = false\n' > "$shim/pyproject.toml"
      command=(poetry --project "$shim" run pytest -p no:cacheprovider)
    fi
    ;;
  unittest:*) command=(python -m unittest discover -s tests -t .) ;;
esac
now() { date +%s.%N; }
started=$(now)
if [ "${6:-}" = values ]; then export SUPERCOV_MUTANTS=1; fi
"$supercov" -- "${command[@]}" > "$out/measure.log" 2>&1
measure_exit=$?
unset SUPERCOV_MUTANTS
measured=$(now)
"$supercov" runs latest mutants test --json > "$out/strong.json" 2> "$out/strong.log"
strong_exit=$?
ended=$(now)
run=$(ls -d .supercov/runs/run_* | head -1)
cp "$run"/strong-mutation.json "$run"/mutants-listed.json "$out"/ 2>/dev/null
"$supercov" runs latest mutants --format jsonl --output "$out/weak.jsonl" > /dev/null 2>&1
for results in .supercov/strong/*/results.jsonl; do
  cat "$results" >> "$out/results.jsonl"
done
python3 - "$out" "$started" "$measured" "$ended" "$measure_exit" "$strong_exit" "$(nproc)" <<'PY'
import json, sys
out, started, measured, ended, measure_exit, strong_exit, cpus = sys.argv[1:]
verdicts = json.load(open(f"{out}/strong-mutation.json"))["mutants"]
# A fresh process can fail during import, before its first test.
ran = json.load(open(f"{out}/strong.json"))["summary"]["ran"]
json.dump({
    "measureSeconds": float(measured) - float(started),
    "strongSeconds": float(ended) - float(measured),
    "mutants": len(verdicts),
    "ran": ran,
    "strongSecondsPerRanMutant": (float(ended) - float(measured)) / max(ran, 1),
    "measureExit": int(measure_exit),
    "strongExit": int(strong_exit),
    "cpus": int(cpus),
}, open(f"{out}/timing.json", "w"), indent=1)
PY
cat "$out/timing.json"
