# Samples the process that runs the tests (not rake, not bundler) and prints where its time went.
if ENV["PROF_OUT"] && $0.include?("rake_test_loader")
  Dir[File.join(ENV["PROF_GEMS"], "extensions/*/*/stackprof-*")].each { |d| $LOAD_PATH.unshift(d) }
  Dir[File.join(ENV["PROF_GEMS"], "gems/stackprof-*/lib")].each { |d| $LOAD_PATH.unshift(d) }
  require "stackprof"
  StackProf.start(mode: ENV.fetch("PROF_MODE", "cpu").to_sym, interval: 200, raw: false)
  PROF_BEGAN = Process.clock_gettime(Process::CLOCK_MONOTONIC)
  at_exit do
    StackProf.stop
    result = StackProf.results
    File.open("#{ENV['PROF_OUT']}.#{Process.pid}", "w") do |out|
      out.puts "wall since start #{((Process.clock_gettime(Process::CLOCK_MONOTONIC) - PROF_BEGAN) * 1000).round} ms, samples #{result[:samples]} (gc #{result[:gc_samples]})"
      frames = result[:frames].values
      total = result[:samples].to_f
      out.puts "-- self"
      frames.sort_by { |f| -f[:samples] }.first(45).each { |f| out.puts format("%6.2f%%  %s  %s:%s", 100 * f[:samples] / total, f[:name], f[:file].to_s.split("/").last(2).join("/"), f[:line]) }
      out.puts "-- with what it calls"
      frames.sort_by { |f| -f[:total_samples] }.first(110).each { |f| out.puts format("%6.2f%%  %s  %s:%s", 100 * f[:total_samples] / total, f[:name], f[:file].to_s.split("/").last(2).join("/"), f[:line]) }
    end
  end
end
