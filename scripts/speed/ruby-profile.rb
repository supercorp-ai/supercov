# frozen_string_literal: true

# Loaded through RUBYOPT only in the two extra runs after timing. Bundler
# may start a separate Ruby for the tests. Keep each process's own samples.
$LOAD_PATH.unshift(File.join(ENV.fetch("SUPERCOV_PROFILE_GEMS"), "gems", "stackprof-0.2.28", "lib"))
require "stackprof"

StackProf.start(mode: :cpu, interval: 200)
at_exit do
  StackProf.stop
  profile = StackProf.results
  if profile
    samples = profile.fetch(:samples)
    rows = profile.fetch(:frames).values.sort_by { |frame| -frame.fetch(:samples) }
    File.open("#{ENV.fetch('SUPERCOV_PROFILE_OUT')}-#{Process.pid}.txt", "w") do |io|
      io.puts "CPU samples #{samples}, missed #{profile[:missed_samples]}"
      io.puts "self\tinclusive\tmethod\tfile"
      rows.each do |frame|
        next if frame[:total_samples].zero?

        io.puts [frame[:samples], frame[:total_samples], frame[:name], "#{File.basename(frame[:file].to_s)}:#{frame[:line]}"].join("\t")
      end
    end
  end
end
