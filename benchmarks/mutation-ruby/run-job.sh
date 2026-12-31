#!/usr/bin/env bash
# One project of the Ruby mutation benchmark: the mutant gem's verdicts on
# every test per mutant, Supercov's strong pass on the same project, their
# times, and the join of the two.
#
#   benchmarks/mutation-ruby/run-job.sh <project> <out-dir>
#
# Needs Ruby 3.4 with Bundler, git, and SUPERCOV_BIN (the supercov binary).
# Jobs: SUPERCOV_STRONG_JOBS and mutant's --jobs are both JOBS (default:
# the machine's CPUs), so the two run as wide.
set -euo pipefail

project="$1"
out="$(mkdir -p "$2" && cd "$2" && pwd)"
here="$(cd "$(dirname "$0")" && pwd)"
jobs="${JOBS:-$(nproc 2>/dev/null || sysctl -n hw.ncpu)}"
work="$(mktemp -d)"

# name repo tag integration subjects require test-command...
case "$project" in
  dry-inflector)
    repo=dry-rb/dry-inflector tag=v1.3.1 integration=rspec subjects='Dry::Inflector*' requires=(dry/inflector)
    command=(bundle exec rspec) dependencies=() ;;
  dotenv)
    repo=bkeepers/dotenv tag=v3.2.0 integration=rspec subjects='Dotenv*' requires=(dotenv)
    command=(bundle exec rspec) ;;
  erubi)
    repo=jeremyevans/erubi tag=1.13.1 integration=minitest subjects='Erubi*' requires=(erubi ./test/test.rb)
    dependencies=('"minitest", "~> 5.25"' '"minitest-global_expectations"')
    command=(bundle exec ruby -Ilib test/test.rb) ;;
  *) echo "unknown project $project" >&2; exit 2 ;;
esac

git clone -q --depth 1 --branch "$tag" "https://github.com/$repo.git" "$work/$project"
cd "$work/$project"
git -c advice.detachedHead=false checkout -q "$tag"

# mutant and its integration in the project's bundle, and every test made a
# candidate for every subject: mutant otherwise picks tests by their names.
if [ ! -f Gemfile ]; then
  # Without `gemspec`: erubi's gemspec requires the library itself, which
  # Bundler would load before anything else.
  printf 'source "https://rubygems.org"\n' > Gemfile
  for dependency in "${dependencies[@]}"; do printf 'gem %s\n' "$dependency" >> Gemfile; done
fi
printf '\ngem "mutant", "0.17.1"\ngem "mutant-%s", "0.17.1"\n' "$integration" >> Gemfile
if [ "$integration" = rspec ]; then
  printf '\nRSpec.configure { |config| config.define_derived_metadata { |metadata| metadata[:mutant_expression] = "%s" } }\n' "$subjects" >> spec/spec_helper.rb
  printf 'gem "rspec"\n' >> Gemfile
else
  mkdir -p "$work/shim"
  # The integration first: it turns `Minitest.autorun` off before a test
  # file's `require "minitest/autorun"` would run the suite in every fork.
  printf 'require "mutant"\nrequire "mutant/integration/minitest"\nMinitest::Test.cover("%s")\n' "$subjects" > "$work/shim/every_test.rb"
  requires=("$work/shim/every_test.rb" "${requires[@]}")
fi
# A mutant whose fork exits before its tests end (a test that calls `exit`)
# fails the run: mutant counts that only with `process_abort`, which Supercov
# always does.
[ -e .mutant.yml ] || printf 'coverage_criteria:\n  process_abort: true\n' > .mutant.yml
bundle config set --local path "$work/bundle" >/dev/null
bundle install --jobs 8 --quiet

git rev-parse HEAD > "$out/revision"
if [ "$integration" = rspec ]; then command+=(--order defined); else command+=(--seed 20261231); fi
export SUPERCOV_STRONG_JOBS="$jobs"
export TIMEFORMAT='%3R'
timeout 120 "${command[@]}" > "$out/plain.log" 2>&1
index=0
for version in before after after before; do
  binary="$SUPERCOV_BIN"
  if [ "$version" = before ]; then binary="$BEFORE"; fi
  label="$index-$version"
  { time SUPERCOV_MUTANTS=1 timeout 180 "$binary" -- "${command[@]}" > "$out/$label.log" 2>&1; } 2> "$out/$label-measured.seconds"
  { time timeout 480 "$binary" runs latest mutants test --json > "$out/$label-strong.json" 2> "$out/$label-strong.log"; } 2> "$out/$label-strong.seconds"
  "$binary" runs latest mutants --format jsonl --output "$out/$label.jsonl"
  mv .supercov "$work/run-$label"
  index=$((index+1))
done
python3 - "$out" <<'PY'
import sys,json,re,statistics
from pathlib import Path
out=Path(sys.argv[1])
def tests(log):
    text=log.read_text()
    result=re.findall(r"^\d+ (?:runs,|examples,).*",text,re.M)
    assert result and all("0 failures" in line for line in result),log
    return result
plain=tests(out/"plain.log")
rows=[]
answers=[]
for f in sorted(out.glob("*.jsonl")):
    trial=f.stem
    assert plain==tests(out/(trial+".log")),trial
    records=[json.loads(line) for line in f.read_text().splitlines()]
    result=json.loads((out/(trial+"-strong.json")).read_text())["summary"]
    assert result["mutants"]==len(records)>0 and result["error"]==0 and result["commandExitCode"]==0 and not result["notRun"],result
    ids={r["id"]: [r["status"],r["weak"],r["strong"]["status"],r["strong"].get("tests")] for r in records}
    assert len(ids)==len(records) and all(t[2] for t in ids.values())
    answers.append(ids)
    def elapsed(key):return float((out/(trial+"-"+key+".seconds")).read_text().strip())
    rows.append(dict(trial=trial,plain=plain,measured=elapsed("measured"),strong=elapsed("strong"),summary=result))
    print(trial,rows[-1]["measured"],rows[-1]["strong"],result,flush=True)
assert len(rows)==4 and all(v.keys()==answers[0].keys() for v in answers)
differences={k:[a[k] for a in answers] for k in answers[0] if any(a[k]!=answers[0][k] for a in answers)}
(out/"paired.json").write_text(json.dumps(dict(rows=rows,differences=differences),indent=2))
assert not differences,len(differences)
PY
