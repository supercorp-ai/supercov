# frozen_string_literal: true

# Development gate for the Ruby frontend. For every file in a corpus it
# applies the plan's insertions the way the runtime does and checks against
# Ruby itself that the transformed source compiles and keeps its line count.
#
# With `--load` it also runs each file twice, once untouched and once
# transformed, each in its own process, and checks that the transformation
# changed nothing: a file that loads untouched still loads with its probes,
# which exercises every wrapped expression, and defines the same number of
# methods. Library files that cannot load outside their own dependency tree
# fail both runs and are skipped.
#
# The runtime's own `Supercov::LoadTime` does the transformation here, so
# this sweep tests the code that ships.
#
# Usage:
#   cargo run -p supercov-engine --example ruby_plan -- FILES... > plan.json
#   ruby scripts/ruby-position-sweep.rb [--load] plan.json
#
# Exit status is non-zero when any file fails.

require "json"

# The methods an instruction sequence defines, wherever they nest.
def method_iseqs(iseq)
  count = iseq.to_a[9] == :method ? 1 : 0
  iseq.each_child { |child| count += method_iseqs(child) }
  count
end
require_relative "../runtime/ruby/supercov_runtime"

# One file, transformed the way the runtime transforms it.
class SweptFile
  attr_reader :source, :transformed

  def initialize(path, plan)
    @source = File.binread(path)
    edits = plan["edits"].flat_map { |edit| [edit["offset"], edit["text"]] }
    @transformed = Supercov::LoadTime.apply_edits(@source, edits)
  end
end

# Probe receiver for `--load`: every call returns exactly what the original
# expression evaluated to, so a file that behaves differently under probes
# raises here instead of passing silently.
class StubProbe
  def b(_key) = 0
  def c(_key, _index, _before, value) = value
  %i[d w u f l n ok hm t].each { |name| define_method(name) { |_key, value| value } }
  %i[pre es hs h hm0 p ok0 z lp].each { |name| define_method(name) { |*| nil } }
end

# The arrays a file's probes store into (`ruby_probes::stored`).
module Supercov
  def self.const_missing(name) = const_set(name, [])
end

# `--load-one` runs in its own process: load one file, with or without its
# insertions, and report how many methods it defines.
def load_one(plan_path, path, probed)
  plans = JSON.parse(File.read(plan_path))
  file = SweptFile.new(path, plans.fetch(path))
  synthetic = "/supercov-sweep/#{File.basename(path)}"
  $__supercov = StubProbe.new
  $__supercov_hits = []
  $__supercov_loop = {}
  iseq = nil
  begin
    source = probed ? file.transformed : file.source.dup.force_encoding(Encoding::UTF_8)
    iseq = RubyVM::InstructionSequence.compile(source, synthetic, synthetic, 1)
    iseq.eval
  rescue Exception => error # rubocop:disable Lint/RescueException
    puts JSON.generate("status" => "unloadable", "error" => "#{error.class}: #{error.message.to_s.lines.first.to_s.strip}")
    return
  end
  puts JSON.generate("status" => "loaded", "methods" => method_iseqs(iseq))
end

# A child that hangs (a file that starts a server at load, say) must not stop
# the sweep.
def run_child(arguments, timeout)
  output = +""
  reader, writer = IO.pipe
  pid = Process.spawn(*arguments, out: writer, err: File::NULL)
  writer.close
  deadline = Process.clock_gettime(Process::CLOCK_MONOTONIC) + timeout
  loop do
    remaining = deadline - Process.clock_gettime(Process::CLOCK_MONOTONIC)
    if remaining <= 0 || IO.select([reader], nil, nil, remaining).nil?
      Process.kill("KILL", pid)
      break
    end
    chunk = begin
      reader.read_nonblock(4096)
    rescue IO::WaitReadable
      next
    rescue EOFError
      break
    end
    output << chunk
  end
  reader.close
  Process.wait(pid)
  output
end

def load_result(plan_path, path, probed)
  output = run_child([RbConfig.ruby, __FILE__, "--load-one", plan_path, path, probed ? "probed" : "plain"], 20)
  JSON.parse(output.to_s.lines.last.to_s)
rescue JSON::ParserError
  { "status" => "crashed", "error" => output.to_s.lines.last.to_s.strip }
end

if ARGV.first == "--load-one"
  load_one(ARGV.fetch(1), ARGV.fetch(2), ARGV.fetch(3) == "probed")
  exit 0
end

load_mode = ARGV.delete("--load")
plan_path = ARGV.fetch(0)
plans = JSON.parse(File.read(plan_path))

files = 0
failures = 0
loaded = 0
methods_seen = 0
plans.each do |path, plan|
  files += 1
  if plan["parseError"]
    puts "PARSE  #{path}: #{plan['parseError']}"
    failures += 1
    next
  end
  file = SweptFile.new(path, plan)
  if file.transformed.count("\n") != file.source.count("\n")
    puts "LINES  #{path}: line count changed"
    failures += 1
    next
  end
  # A path of its own, as each file has.
  synthetic = "/supercov-sweep/#{files}/#{File.basename(path)}"
  begin
    RubyVM::InstructionSequence.compile(file.transformed, synthetic, synthetic, 1)
  rescue SyntaxError => error
    puts "SYNTAX #{path}: #{error.message.lines.first&.strip}"
    failures += 1
    next
  end
  missing = []
  if load_mode
    plain = load_result(plan_path, path, false)
    if plain["status"] == "loaded"
      probed = load_result(plan_path, path, true)
      if probed["status"] == "loaded"
        loaded += 1
        methods_seen += plain["methods"]
        if plain["methods"] != probed["methods"]
          missing << "defines #{plain['methods']} method(s) untouched but #{probed['methods']} with probes"
        end
      else
        missing << "loads untouched but not with its probes: #{probed['error']}"
      end
    end
  end
  next if missing.empty?

  failures += 1
  puts "LOAD   #{path}:"
  missing.each { |entry| puts "         #{entry}" }
end

summary = "#{files} file(s), #{failures} failing"
summary += ", #{loaded} file(s) loaded and #{methods_seen} method(s) checked" if load_mode
puts summary
exit(failures.zero? ? 0 : 1)
