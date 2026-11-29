#!/usr/bin/env bash
# One project's strong verdicts under one Supercov binary: the measured run,
# the strong pass, and each mutant's id, status and reason as JSON lines.
#
#   benchmarks/mutation-ruby/ab.sh <project> <supercov-binary> <out.jsonl>
set -euo pipefail
project="$1" binary="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")" out="$3"
out="$(mkdir -p "$(dirname "$out")" && cd "$(dirname "$out")" && pwd)/$(basename "$out")"
work="$(mktemp -d)"
case "$project" in
  dry-inflector) repo=dry-rb/dry-inflector tag=v1.3.1 command=(bundle exec rspec) ;;
  dotenv) repo=bkeepers/dotenv tag=v3.2.0 command=(bundle exec rspec) ;;
  erubi) repo=jeremyevans/erubi tag=1.13.1 command=(bundle exec ruby -Ilib test/test.rb) ;;
  ostruct) repo=ruby/ostruct tag=v0.6.3
    command=(ruby -Ilib -Itest/lib -rhelper -e 'Dir["test/**/test_*.rb"].sort.each { |file| require File.expand_path(file) }') ;;
  json_test_data) repo=oscaralanpierce/json_test_data tag=1.2.0 command=(bundle exec cucumber --publish-quiet) ;;
  *) echo "unknown project $project" >&2; exit 2 ;;
esac
git clone -q --depth 1 --branch "$tag" "https://github.com/$repo.git" "$work/$project"
cd "$work/$project"
case "$project" in
  erubi)
    printf 'source "https://rubygems.org"\ngem "minitest", "~> 5.25"\ngem "minitest-global_expectations"\n' > Gemfile ;;
  ostruct)
    export GEM_HOME="$work/gems" GEM_PATH="$work/gems:$(ruby -e 'print Gem.default_dir')"
    export PATH="$GEM_HOME/bin:$PATH"
    gem install --no-document --silent test-unit test-unit-ruby-core ;;
  json_test_data)
    printf 'source "https://rubygems.org"\ngem "regexp-examples"\ngem "json-schema"\ngem "rspec-expectations"\ngem "cucumber"\n' > Gemfile
    rm -f Gemfile.lock
    printf 'Before { srand(1) }\n' > features/support/seed.rb
    sed -i.orig '/overalls/d' features/support/env.rb && rm features/support/env.rb.orig ;;
esac
if [ -f Gemfile ]; then
  bundle config set --local path "$work/bundle" >/dev/null
  bundle install --jobs 8 --quiet
fi
"$binary" -- "${command[@]}" > "$out.run.log" 2>&1 || true
SUPERCOV_STRONG_JOBS="$(nproc)" timeout 1500 "$binary" runs latest mutants test --json > "$out.strong.json" 2> "$out.strong.log" || true
"$binary" runs latest mutants --format jsonl --output "$work/mutants.jsonl" > /dev/null 2>&1 || true
ruby -rjson -e 'File.foreach(ARGV[0]) { |line| m = JSON.parse(line); s = m["strong"] || {}; puts JSON.generate("id" => m["id"], "status" => s["status"], "reason" => s["reason"]) }' "$work/mutants.jsonl" > "$out"
wc -l "$out"
