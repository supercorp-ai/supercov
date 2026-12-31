# frozen_string_literal: true

# Checks a Ruby strong pass by hand, for runners the mutant gem has no
# integration for: every mutant the pass ran is run again on its own, the
# whole suite in a fresh process with only that mutant switched on, and its
# verdict is the suite's exit status. Nothing of the pass's own runner is
# used: no candidate tests, no forks, no stopping at the first failure.
#
#   ruby by-hand.rb <project-dir> <jobs> -- <test command...>
#
# Run it in the project after `supercov runs latest mutants test`: it reads
# that pass's plan and results under .supercov/strong. Prints a JSON
# summary: how many verdicts agree, each that does not, and the mutants the
# suite killed.

require "json"

Encoding.default_external = Encoding::UTF_8

separator = ARGV.index("--") or abort("usage: by-hand.rb <project-dir> <jobs> -- <command...>")
project, jobs = ARGV[0...separator]
# Absolute: a Ruby process a test starts elsewhere loads the runtime too.
project = File.expand_path(project)
command = ARGV[(separator + 1)..]
jobs = Integer(jobs)
pass = Dir[File.join(project, ".supercov/strong/*/ruby/strong-plan.marshal")].max_by { |path| File.mtime(path) } or abort("no strong pass")
directory = File.dirname(pass, 2)
# The same binary plan the just-finished pass gave to its Ruby workers.
plan = Marshal.load(File.binread(pass)) # rubocop:disable Security/MarshalLoad
verdicts = File.readlines(File.join(directory, "results.jsonl")).map { |line| JSON.parse(line) }.reject { |each| each["summary"] }.to_h { |each| [each["id"], each["status"]] }
runtime = File.join(directory, "ruby/runtime/supercov_strong.rb")

run = lambda do |active|
  environment = {
    "RUBYOPT" => "-r#{runtime} #{ENV.fetch('RUBYOPT', '')}".strip,
    "SUPERCOV_STRONG_RUBY_PLAN" => pass,
    "SUPERCOV_STRONG_SWITCHES_ONLY" => "1",
    "SUPERCOV_ACTIVE_MUTANT" => active,
  }
  started = Process.clock_gettime(Process::CLOCK_MONOTONIC)
  pid = Process.spawn(environment, *command, chdir: project, out: File::NULL, err: File::NULL, pgroup: true)
  deadline = started + 120
  status = nil
  loop do
    _, status = Process.wait2(pid, Process::WNOHANG)
    break if status
    if Process.clock_gettime(Process::CLOCK_MONOTONIC) > deadline
      Process.kill("KILL", -pid)
      _, status = Process.wait2(pid)
      return [:timeout, status]
    end
    sleep 0.01
  end
  [status.success? ? :passed : :failed, status]
end

baseline, = run.call("-")
abort("the suite fails without a mutant: nothing to compare") unless baseline == :passed

# BY_HAND_SHARD=<i>/<n>: the i-th of n shares of the plan's mutants (every
# n-th, from the i-th), so a suite too slow to check whole on one runner is
# checked whole across n.
shard, shards = ENV.fetch("BY_HAND_SHARD", "1/1").split("/").map { |part| Integer(part) }
mine = plan["mutants"].each_with_index.select { |_, at| at % shards == shard - 1 }.map(&:first)
queue = Queue.new
mine.each { |mutant| queue << mutant }
queue.close
checked = Queue.new
# BY_HAND_SECONDS: past it, no mutant starts, and what was checked is
# written; a suite too slow to check every mutant in the job's time (a
# whole Cucumber suite per mutant, 1,313 times, on 4 CPUs) reports a part.
stop_at = Process.clock_gettime(Process::CLOCK_MONOTONIC) + Float(ENV.fetch("BY_HAND_SECONDS", Float::INFINITY))
Array.new(jobs) do
  Thread.new do
    while (mutant = queue.pop)
      break if Process.clock_gettime(Process::CLOCK_MONOTONIC) > stop_at

      outcome, = run.call("#{mutant['file']}##{mutant['index']}")
      checked << [mutant["id"], outcome]
    end
  end
end.each(&:join)

killed = ->(status) { %w[killed timeout].include?(status) }
disagreements = []
killed_by_hand = []
counts = Hash.new(0)
until checked.empty?
  id, outcome = checked.pop
  # Both timeouts count against survival, but retain the distinction
  # between a deadline and a failing suite in each runner's counts.
  by_hand = { passed: "survived", failed: "killed", timeout: "timeout" }.fetch(outcome)
  strong = verdicts.fetch(id)
  abort("no usable strong verdict for #{id}") if strong.nil? || strong == "error"
  counts["byHand:#{by_hand}"] += 1
  killed_by_hand << id if killed.call(by_hand)
  counts["strong:#{strong}"] += 1
  next if killed.call(strong) == killed.call(by_hand)

  disagreements << { id: id, strong: strong, byHand: by_hand, outcome: outcome }
end
puts JSON.pretty_generate(mutants: plan["mutants"].size, shard: "#{shard}/#{shards}", share: mine.size, checked: counts.select { |key, _| key.start_with?("byHand:") }.values.sum, counts: counts, disagreements: disagreements, killed: killed_by_hand.sort)
