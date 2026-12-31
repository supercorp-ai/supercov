# frozen_string_literal: true

require "minitest/autorun"
require "tmpdir"
require "open3"
require_relative "check-runs"

class CheckRunsTest < Minitest::Test
  def with_runs(summary, tests, skipped)
    Dir.mktmpdir do |dir|
      measured = "#{summary}\n[supercov] Ruby coverage: #{tests} test(s) across 7 source file(s)\n"
      (1..5).each do |i|
        File.write(File.join(dir, "plain-#{i}.log"), summary)
        %w[unprobed probed].each { |name| File.write(File.join(dir, "#{name}-#{i}.log"), measured) }
      end
      %w[unprobed probed supercov-run].each { |name| File.write(File.join(dir, "#{name}.log"), measured) }
      outcomes = { passed: tests - skipped, failed: 0, skipped: skipped }
      File.write(File.join(dir, "measured.json"), JSON.generate(data: { tests: tests, testExitCode: 0, testOutcomes: outcomes }))
      assert_equal 18, check_runs(dir)[:checkedRuns]
      yield dir
    end
  end

  def test_a_missing_declaration_in_one_timed_run
    with_runs("1138 examples, 0 failures, 14 pending", 1138, 10) do |dir|
      path = File.join(dir, "probed-3.log")
      File.write(path, File.read(path).sub("1138 test(s)", "1128 test(s)"))
      assert_match(/probed-3.*1128.*1138/, assert_raises(RuntimeError) { check_runs(dir) }.message)
    end
  end

  def test_unexpected_failure_even_with_the_right_total
    with_runs("2 examples, 0 failures", 2, 0) do |dir|
      path = File.join(dir, "measured.json")
      data = JSON.parse(File.read(path))
      data["data"]["testOutcomes"].merge!("passed" => 1, "failed" => 1)
      File.write(path, JSON.generate(data))
      assert_raises(RuntimeError) { check_runs(dir) }
    end
  end

  def test_plain_minitest_differs_or_is_missing
    with_runs("100 runs, 173 assertions, 0 failures, 0 errors, 0 skips", 100, 0) do |dir|
      path = File.join(dir, "plain-5.log")
      File.write(path, File.read(path).sub("173", "172"))
      assert_raises(RuntimeError) { check_runs(dir) }
      File.write(path, "")
      assert_raises(RuntimeError) { check_runs(dir) }
    end
  end

  def test_by_hand_jobs_check_the_extra_run_with_value_probes
    ["37 tests, 127 assertions, 0 failures, 0 errors, 0 pendings, 0 omissions, 0 notifications",
     "28 scenarios (28 passed)\n84 steps (84 passed)"].each do |summary|
      with_runs(summary, summary.to_i, 0) do |dir|
        path = File.join(dir, "supercov-probed-run.log")
        File.write(path, File.read(File.join(dir, "supercov-run.log")))
        assert_equal 19, check_runs(dir, by_hand: true)[:checkedRuns]
        File.write(path, summary)
        assert_raises(RuntimeError) { check_runs(dir, by_hand: true) }
      end
    end
  end

  def test_replay_reads_the_plan_written_by_the_driver
    binary = File.expand_path(ENV.fetch("SUPERCOV_BIN"))
    replay = File.join(__dir__, "by-hand.rb")
    Dir.mktmpdir do |dir|
      Dir.mkdir(File.join(dir, "lib"))
      Dir.mkdir(File.join(dir, "test"))
      File.write(File.join(dir, "lib/check.rb"), "def cost(n)\n  n + 4\nend\n")
      File.write(File.join(dir, "test/check_test.rb"), <<~RUBY)
        require "minitest/autorun"
        require "check"
        class PriceTest < Minitest::Test
          def test_cost
            assert_equal 5, cost(1)
          end
        end
      RUBY
      command = [RbConfig.ruby, "-Ilib", "test/check_test.rb"]
      output, status = Open3.capture2e(binary, "--", *command, chdir: dir)
      assert status.success?, output
      output, error, status = Open3.capture3({ "SUPERCOV_STRONG_KEEP" => "1" }, binary, "runs", "latest",
                                             "mutants", "test", "--json", chdir: dir)
      assert status.success?, error
      ran = JSON.parse(output).fetch("summary").fetch("ran")
      assert_operator ran, :>, 0
      output, error, status = Open3.capture3({ "BY_HAND_SECONDS" => nil, "BY_HAND_SHARD" => nil },
                                             RbConfig.ruby, replay, dir, "2", "--", *command)
      assert status.success?, error
      report = JSON.parse(output)
      assert_equal ran, report.fetch("checked")
      assert_empty report.fetch("disagreements")
    end
  end
end
