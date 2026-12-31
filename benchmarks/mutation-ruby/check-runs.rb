# frozen_string_literal: true

# Compare the runners' own summaries before accepting the measured times.
# The same omission on two versions of Supercov would pass a comparison
# between their coverage reports alone.
require "json"

def runner(log, path)
  summaries = log.scan(/^(\d+) examples?, (\d+) failures?(?:, (\d+) pending)?\s*$/).map do |examples, failures, pending|
    raise "#{path}: RSpec failures" unless failures == "0"

    { runner: "rspec", tests: examples.to_i, pending: pending.to_i }
  end
  log.scan(/^(\d+) runs?, (\d+) assertions?, (\d+) failures?, (\d+) errors?, (\d+) skips?\s*$/) do |runs, assertions, failures, errors, skips|
    raise "#{path}: Minitest failures or errors" unless failures == "0" && errors == "0"

    summaries << { runner: "minitest", tests: runs.to_i, assertions: assertions.to_i, skips: skips.to_i }
  end
  raise "#{path}: expected one nonempty test suite" unless summaries.one? && summaries.first[:tests].positive?

  summaries.first
end

def check_runs(out)
  series = %w[plain unprobed probed].flat_map { |name| (1..5).map { |i| "#{name}-#{i}" } }
  runs = series + %w[unprobed probed supercov-run]
  reference = nil
  runs.each do |name|
    path = File.join(out, "#{name}.log")
    log = File.read(path).gsub(/\e\[[0-9;]*m/, "")
    observed = runner(log, path)
    reference ||= observed
    raise "#{path}: #{observed} differs from plain #{reference}" unless observed == reference
    next if name.start_with?("plain-")

    counts = log.scan(/^\[supercov\] Ruby coverage: (\d+) test\(s\) across /).flatten.map(&:to_i)
    raise "#{path}: recorded #{counts.inspect}, expected #{reference[:tests]} tests" unless counts == [reference[:tests]]
  end
  result = JSON.parse(File.read(File.join(out, "measured.json"))).fetch("data")
  outcomes = result.fetch("testOutcomes")
  # Expected failures are successful outcomes. RSpec also counts these as pending.
  total = outcomes.fetch("passed") + outcomes.fetch("skipped")
  unless result.fetch("testExitCode").zero? && result.fetch("tests") == reference[:tests] && total == reference[:tests] && outcomes.values.sum == total
    raise "measured run: #{outcomes} differs from plain #{reference}"
  end
  { plain: reference, checkedRuns: runs.length, measuredOutcomes: outcomes }
end

puts JSON.pretty_generate(check_runs(ARGV.fetch(0))) if $PROGRAM_NAME == __FILE__
