# frozen_string_literal: true

# Supercov's stdlib-only Ruby runtime.
#
# Rust decides the denominator ahead of the run and ships it as a probe plan.
# This file, loaded through RUBYOPT before any application code, does three
# things and nothing else:
#
# 1. Starts Ruby's own Coverage module for one-shot lines, which measure what
#    loads without probes: a file it could not instrument, and a statement
#    inside a Ractor block.
# 2. Installs a RubyVM::InstructionSequence.load_iseq hook that splices the
#    plan's probe calls into application sources in memory as they load. The
#    files on disk are never touched; no insertion contains a newline.
# 3. Writes commit-framed evidence records that Rust joins into the run.
#
# It never computes a coverage verdict and never requires anything outside
# the standard library.

require "coverage"
# RubyGems loads it, but a process started with `--disable-gems` (test-unit's
# `assert_separately`) has not: the process record names the interpreter.
require "rbconfig"
require_relative "supercov_kept"
# No `require "json"`: this file loads through RUBYOPT before Bundler sets up,
# and activating the json default gem here would clash with an application
# whose Gemfile pins another version. The plan is Ruby's Marshal and the
# evidence records use the small encoder below.

module Supercov
  PLAN_VERSION = 3
  EVIDENCE_VERSION = 2
  PLAN_ENV = "SUPERCOV_RUBY_PLAN"
  EVIDENCE_DIR_ENV = "SUPERCOV_RUBY_EVIDENCE_DIR"
  RUN_ID_ENV = "SUPERCOV_RUN_ID"
  WORKER_ENV = "SUPERCOV_RUBY_WORKER"
  CONTEXT_ENV = "SUPERCOV_CONTEXT"
  # Set by Supercov's `docker` launcher in a service built from the copy.
  CONTAINER_ENV = "SUPERCOV_CONTAINER"
  SOURCE_ROOT_ENV = "SUPERCOV_RUBY_SOURCE_ROOT"
  # This runtime's own files.
  OWN = "#{File.realpath(__dir__)}/"
  # Where compiled files are kept from run to run.
  KEPT_ENV = "SUPERCOV_RUBY_COMPILED"
  DEBUG = !ENV["SUPERCOV_RUBY_DEBUG"].to_s.empty?
  # Escape hatch: a comma-separated list of path fragments to measure through
  # Ruby's Coverage module alone, without probe insertions.
  SKIP_PROBES = ENV["SUPERCOV_RUBY_SKIP_PROBES"].to_s.split(",").map(&:strip).reject(&:empty?)

  TRANSPORT_MAGIC = "SCVRUBY1".b
  # Version 2 checksums records with CRC-32 (zlib's, in C); version 1 with
  # FNV-1a computed here byte by byte, where zlib cannot be loaded safely.
  TRANSPORT_VERSION = 2
  TRANSPORT_VERSION_FNV = 1
  TRANSPORT_HEADER_SIZE = 64
  TRANSPORT_RECORD_HEADER_SIZE = 16
  TRANSPORT_INITIAL_CAPACITY = 1024 * 1024
  TRANSPORT_MAX_CAPACITY = 512 * 1024 * 1024
  TRANSPORT_MAX_RECORD_SIZE = 4 * 1024 * 1024
  MAX_OPEN_EVALUATIONS = 64

  # What the probes of a phase stored. A probe that says "this happened" is
  # `(::Supercov::P<block>[<slot>] || (::Supercov::P<block>[<slot>] =
  # $__supercov_hits << <number>))`: a number is a slot of the array for its
  # block of 16,384, filled once the phase has it, so that storing it again
  # reads one array slot. `HITS`, which `$__supercov_hits` is, lists what the
  # phase's end has to write and to empty. While threads run tests side by
  # side it is an `Apart` instead, which gives each number to the thread's own
  # context, and fills no slot.
  BLOCK_BITS = 14
  SLOT = (1 << BLOCK_BITS) - 1
  BLOCKS = []
  # What was stored through a call (see hit).
  SEEN = {}
  # Those of the files loaded so far, and how many numbers for each make it
  # quicker to empty them whole (see take_hits).
  LOADED = []
  FEW = 4
  HITS = []

  class Apart
    def initialize(runtime)
      @runtime = runtime
    end

    def <<(number)
      @runtime.store(number)
      nil
    end
  end

  # A number that only the call knows. One operator each time: a suite of
  # test-unit loads power_assert, which redefines Ruby's own, and finding the
  # slot took four.
  def self.hit(number) = (SEEN[number] ||= $__supercov_hits << number)

  # The arrays a file's probes name, before it loads.
  def self.block(number)
    BLOCKS[number] ||= [].tap do |slots|
      const_set(:"P#{number}", slots)
      LOADED << slots
    end
  end

  # Evidence transport: a preallocated file of framed records, JSON (kind 0)
  # or what a context's boundary writes (kind 1, `write_boundary`). Each frame
  # is [commit u8][kind u8][2 zero][length u32][checksum u32][4 zero][payload][pad to 8].
  # The commit byte is written last so a killed process never leaves a
  # committed frame without its payload.
  # JSON output without the json gem.
  module Encode
    module_function

    # The plan file is Marshal written by Supercov itself, holding only
    # hashes, arrays, strings, numbers, booleans and nil: first what every
    # process needs, then each file's own parts, read when that file loads.
    # Returns the first and where the others start.
    def load_plan(path)
      File.open(path, "rb") do |file|
        plan = Marshal.load(file) # rubocop:disable Security/MarshalLoad
        raise "Supercov Ruby plan #{path} is not a Hash" unless plan.is_a?(Hash)

        [plan, file.pos]
      end
    end

    ESCAPES = { '"' => '\\"', "\\" => "\\\\", "\n" => "\\n", "\r" => "\\r", "\t" => "\\t", "\b" => "\\b", "\f" => "\\f" }.freeze
    ESCAPED = /["\\\x00-\x1f]/

    def json(value, out = +"")
      case value
      when nil then out << "null"
      when true then out << "true"
      when false then out << "false"
      when Integer then out << value.to_s
      when Float
        raise ArgumentError, "non-finite float #{value}" unless value.finite?

        out << value.to_s
      when String then string(value, out)
      when Symbol then string(value.to_s, out)
      when Array
        out << "["
        value.each_with_index do |item, index|
          out << "," if index > 0
          json(item, out)
        end
        out << "]"
      when Hash
        out << "{"
        first = true
        value.each do |key, item|
          out << "," unless first
          first = false
          string(key.to_s, out)
          out << ":"
          json(item, out)
        end
        out << "}"
      else
        string(value.to_s, out)
      end
      out
    end

    def string(text, out)
      text = text.encode("UTF-8", invalid: :replace, undef: :replace) unless text.encoding == Encoding::UTF_8 && text.valid_encoding?
      text = text.scrub unless text.valid_encoding?
      out << '"'
      text = text.gsub(ESCAPED) { |char| ESCAPES[char] || format("\\u%04x", char.ord) } if text.match?(ESCAPED)
      out << text
      out << '"'
    end
  end

  class Transport
    attr_reader :path

    def initialize(directory, worker, pid)
      Dir.mkdir(directory) unless Dir.exist?(directory)
      safe_worker = worker.gsub(/[^A-Za-z0-9._-]/, "_")
      token = format("%x-%x", Process.clock_gettime(Process::CLOCK_REALTIME, :nanosecond), object_id & 0xFFFF)
      @path = File.join(directory, "#{safe_worker}.#{pid}.#{token}.mmap")
      # Readable outside a container, whose user (root) owns it there.
      @file = File.open(@path, File::RDWR | File::CREAT | File::EXCL, ENV[CONTAINER_ENV] == "1" ? 0o644 : 0o600)
      @file.binmode
      @file.sync = true
      @capacity = TRANSPORT_INITIAL_CAPACITY
      @file.truncate(@capacity)
      @cursor = TRANSPORT_HEADER_SIZE
      @dropped = 0
      @lock = Mutex.new
      @crc32 = Transport.crc32
      version = @crc32 ? TRANSPORT_VERSION : TRANSPORT_VERSION_FNV
      @buffer = map
      header = [TRANSPORT_MAGIC, version, TRANSPORT_HEADER_SIZE, @capacity, 0, pid].pack("a8L<L<Q<Q<Q<")
      put(header.ljust(TRANSPORT_HEADER_SIZE, "\0"), 0)
    end

    # Probes fire from whichever thread runs the test, so frame allocation and
    # the two writes happen under one lock; a torn frame would otherwise be
    # read back as corruption.
    def write(record)
      write_json(Encode.json(record))
    end

    # A record already written as JSON.
    def write_json(json) = write_frame(0, json)

    # What one context stored since its last boundary, whether its first
    # assertion is what ends it, and the phase that starts there (`starting`,
    # 0 for none): one record, so a boundary costs one write whatever a test
    # ran. An evaluation is the number the runtime keeps it by
    # (`Runtime#probe_decision`); the probes' numbers take a byte to five each.
    def write_boundary(context, numbers, evaluations, asserted, starting, at, attempt, phase)
      text = evaluations.empty? ? numbers.pack("U*") : evaluations.pack("Q<*") << numbers.pack("U*").force_encoding(Encoding::BINARY)
      write_frame(1, text, [context, starting, at, attempt, asserted ? phase | ASSERTED : phase, evaluations.size])
    end

    # A boundary's fields, ahead of its evaluations and numbers.
    FIELDS = %i[u64 u64 s64 u32 u32 u32].freeze
    FIELDS_SIZE = 36

    PHASES = { "setup" => 1, "call" => 2, "teardown" => 3 }.freeze
    ASSERTED = 4

    def write_frame(kind, text, fields = nil)
      size = text.bytesize
      size += FIELDS_SIZE if fields
      @lock.synchronize do
        if size > TRANSPORT_MAX_RECORD_SIZE
          drop
          return
        end
        next_cursor = (@cursor + TRANSPORT_RECORD_HEADER_SIZE + size + 7) & ~7
        if next_cursor > @capacity && !grow(next_cursor)
          drop
          return
        end
        # Padded by the zeros the file is made of, and committed last. Placed
        # field by field: `pack` reads its format again for every record.
        if (buffer = @buffer)
          payload = at = @cursor + TRANSPORT_RECORD_HEADER_SIZE
          if fields
            buffer.set_values(FIELDS, at, fields)
            at += FIELDS_SIZE
          end
          buffer.set_string(text, at)
          buffer.set_value(:U8, @cursor + 1, kind)
          buffer.set_value(:u32, @cursor + 4, size)
          buffer.set_value(:u32, @cursor + 8, checksum(buffer.get_string(payload, size)))
          buffer.set_value(:U8, @cursor, 1)
        else
          payload = text.b
          payload = fields.pack("Q<2q<L<3") << payload if fields
          @file.pwrite([kind << 8, size, checksum(payload), 0].pack("L<4") << payload, @cursor)
          @file.pwrite("\x01".b, @cursor)
        end
        @cursor = next_cursor
      end
    end

    def close
      @lock.synchronize do
        unmap
        @file.close unless @file.closed?
      end
    end

    private

    # Frames are stored through a shared mapping of the file: a store reaches
    # the same page cache a `pwrite` does, and stays there whatever happens
    # to the process, without a system call per write. The payload is still
    # stored before its commit byte. Where the file cannot be mapped (a
    # filesystem without shared mappings), positioned writes do the same.
    def map
      # Mapping warns that IO::Buffer is experimental; the warning would be
      # the measured program's output, not its own.
      experimental = ::Warning[:experimental]
      ::Warning[:experimental] = false
      begin
        ::IO::Buffer.map(@file, @capacity, 0)
      ensure
        ::Warning[:experimental] = experimental
      end
    rescue StandardError
      nil
    end

    def unmap
      buffer = @buffer
      @buffer = nil
      buffer&.free
    end

    def put(bytes, offset)
      if @buffer
        @buffer.set_string(bytes, offset)
      else
        @file.pwrite(bytes, offset)
      end
    end

    # zlib's `crc32`, loaded from Ruby's own extension directory by path, so
    # no zlib gem is activated before Bundler picks the project's: where the
    # project's lockfile names a zlib of its own, it is left alone. nil where
    # it cannot be had.
    def self.crc32
      return ::Zlib.method(:crc32) if defined?(::Zlib)

      gemfile = ENV["BUNDLE_GEMFILE"].to_s
      lock = gemfile.empty? ? "Gemfile.lock" : "#{gemfile}.lock"
      return nil if File.file?(lock) && File.foreach(lock).any? { |line| line.start_with?("    zlib (") }

      extension = File.join(RbConfig::CONFIG["archdir"], "zlib.#{RbConfig::CONFIG['DLEXT']}")
      return nil unless File.file?(extension)

      require extension
      ::Zlib.method(:crc32)
    rescue LoadError, SystemCallError
      nil
    end

    def checksum(payload)
      return @crc32.call(payload) if @crc32

      value = 0x811C9DC5
      payload.each_byte do |byte|
        value ^= byte
        value = (value * 0x01000193) & 0xFFFFFFFF
      end
      value
    end

    def grow(required)
      capacity = @capacity
      capacity = [capacity * 2, TRANSPORT_MAX_CAPACITY].min while capacity < required && capacity < TRANSPORT_MAX_CAPACITY
      return false if capacity < required

      # A file is not resized under its own mapping (Windows refuses it).
      mapped = !@buffer.nil?
      unmap
      @file.truncate(capacity)
      @capacity = capacity
      @buffer = map if mapped
      put([capacity].pack("Q<"), 16)
      true
    end

    def drop
      @dropped += 1
      put([@dropped].pack("Q<"), 24)
    end
  end

  class Runtime
    attr_reader :plan, :root, :worker, :closed
    attr_accessor :adapter_active

    def initialize(plan_path, evidence_dir, run_id, worker)
      @plan_path = plan_path
      @plan, @file_plans_at = Encode.load_plan(plan_path)
      raise "unsupported Supercov Ruby plan version #{@plan['version'].inspect}" unless @plan["version"] == PLAN_VERSION

      @root = File.realpath(@plan["root"])
      # A server a browser suite starts runs in Supercov's copy of the
      # project, `root`, and may still load the project from where it is: a
      # Gemfile `path:` gem or an absolute `require`.
      source_root = ENV[SOURCE_ROOT_ENV].to_s
      @source_root = source_root.empty? ? nil : File.realpath(source_root)
      @files = @plan["files"]
      @planned = @files.to_h { |file, _| [File.join(@root, file), file] }
      # In an image built from the copy (Supercov's `docker` launcher says
      # so), the copy's files are at a path of the image's own (`/app`),
      # found from the first file loaded from it (`container_relative`).
      @container_map = nil
      @container_tried = {}
      @in_container = ENV[CONTAINER_ENV] == "1"
      # The mutant-value probes of the files loaded.
      @probes = {}
      @evidence_dir = evidence_dir
      @run_id = run_id
      @worker = worker
      @adapter_active = false
      @closed = false
      @mutex = Mutex.new
      @seen_lock = Mutex.new
      @transport_lock = Mutex.new
      @transport = nil
      @transport_pid = nil
      @context = 0
      @next_context = 1
      @identities = {}
      @seen_hits = {}
      # The test attempts named so far, and the last one with its number.
      @attempts = 0
      @attempt = nil
      # Whose hits `HITS` holds.
      @owner = 0
      @together = true
      @compiled = {}
      kept = ENV[KEPT_ENV].to_s
      checksum = Transport.crc32 unless kept.empty? || @in_container
      @kept = Kept.new(kept, File.dirname(plan_path), checksum) if checksum
      @unprobed_lines = {}
      @unprobed_files = {}
      @lines_by_file = {}
      # What was loaded before this runtime started Coverage (a gemspec's
      # `require "x/version"` as `-rbundler/setup` evaluates it, ahead of
      # RUBYOPT's own `-r`) is in no Coverage result: Ruby counts only what
      # it compiles after `Coverage.start`. Such a file carries no probes,
      # and reading Coverage after every test would find nothing for it, so
      # only what loads from here on can call for that.
      @features_seen = $LOADED_FEATURES.size
      @pending_hits = {}
      @id_numbers = {}
      # Per context, what its probes stored since the last boundary and its
      # loops under way (see sheet).
      @sheets = {}
      @apart = Apart.new(self)
      @loops_by_thread = ByThread.new(self, 1)
      @open_by_thread = ByThread.new(self, 3)
      # Per context, each value record's outcomes seen, as bits.
      @value_bits = {}
      # Per context, the value probes whose every kind has differed there.
      @values_done = {}
      @value_counts = {}
      # Per context, the value outcomes not written yet, as bits by id:
      # written at the next boundary with the hits (see flush_hits).
      @pending_values = {}
      # Value ids that have differed in any test, and the probes all of
      # whose ids have.
      @differed = {}
      @everywhere = {}
      # By probe key, true where the probe has nothing left to find in the
      # one context every thread runs in: `Probe` then gives the value back
      # without a call here. Emptied whenever a context starts or ends.
      @value_skip = []
      @builtins = {}
      @limitations = {}
      @active_threads = {}
      @asserted = {}
      @assertion_hooks = {}
      @hooked_features = nil
      @realpath_cache = {}
      @saw_file = false
      @matched_file = false
      @coverage_of_compiled = (RUBY_VERSION.split(".").first(2).map(&:to_i) <=> [3, 4]) >= 0
      # Coverage is read at every phase's end only once a measured file has
      # been loaded without probes.
      @stdlib_every_phase = false
      route
    end

    # Whether some file's lines are Ruby's Coverage's to report: one loaded
    # without probes.
    def coverage_alone? = @stdlib_every_phase || features_without_probes?

    # Ruby's own line table decides which lines can ever be counted. A
    # statement of a file loaded without probes whose first line is not
    # countable on this interpreter (the `case ... in` line on 3.3, for
    # example) is declared unmeasured instead of appearing as a gap the tests
    # could never close.
    def declare_uncountable_lines_for(absolute, lines)
      return unless File.file?(absolute)

      stub = begin
        Coverage.line_stub(absolute)
      rescue StandardError
        return
      end
      lines.each do |line, id|
        next unless stub[line - 1].nil?

        limitation(
          "ruby-line-not-countable",
          "Ruby #{RUBY_VERSION} records no line event for this statement's first line, so it cannot be observed on this interpreter",
          relative(absolute),
          id,
        )
      end
    end

    # A planned file's own part of the plan: what loading it with probes
    # needs, or (`detail`) what it takes to report it without them.
    def file_plan(file, detail: false)
      read_plan(file_plan_text(file, detail: detail))
    end

    def file_plan_text(file, detail: false)
      offset, size = @files[file].fetch(detail ? 1 : 0)
      File.binread(@plan_path, size, @file_plans_at + offset)
    end

    def file_plan_at(file) = @file_plans_at + @files[file].first.first

    def read_plan(text)
      plan = Marshal.load(text) # rubocop:disable Security/MarshalLoad
      # Numbered by line or by probe: written as pairs, a Hash's keys being
      # text there.
      %w[lines unprobed values].each { |name| plan[name] = plan[name].each_slice(2).to_h if plan[name] }
      plan
    end

    # The statements Ruby's own line table can report, by line.
    def lines_of(absolute)
      @lines_by_file[absolute] ||= file_plan(@planned.fetch(absolute), detail: true)["lines"]
    end

    # -- source transformation ----------------------------------------------

    # Called by the load_iseq hook for every file Ruby is about to compile.
    # Returns nil for files outside the plan so the default loader runs.
    def compile(path)
      absolute = realpath(path)
      file = absolute && @planned[absolute]
      # In an image of the copy, a file is the copy's by its path there.
      if file.nil? && @in_container && absolute && (inside = relative(absolute))
        absolute = File.join(@root, inside)
        file = @planned[absolute]
      end
      return nil if file.nil? || @unprobed_files[absolute]

      # Ruby 3.3 applies no Coverage to a file compiled here, so while the
      # program has started Coverage of its own, its files load untouched
      # and both read them through Coverage.
      if SharedCoverage.program? && !@coverage_of_compiled
        uninstrumented(absolute, "the program started Ruby's Coverage itself, which Ruby #{RUBY_VERSION} does not apply to a file compiled with probes, so it was measured through Ruby's Coverage module alone")
        return nil
      end

      if SKIP_PROBES.any? { |fragment| absolute.include?(fragment) }
        uninstrumented(absolute, "SUPERCOV_RUBY_SKIP_PROBES asked for this file to be measured through Ruby's Coverage module alone")
        return nil
      end

      source = File.binread(path)
      @matched_file = true
      text = file_plan_text(file)
      plan = read_plan(text)
      edits = plan["edits"]
      # Nothing to insert: Ruby's own loader compiles the untouched file, with
      # whatever cache (bootsnap) it keeps, exactly as without Supercov.
      return nil if edits.empty?

      first, last = plan["blocks"]
      first.upto(last) { |number| Supercov.block(number) }
      @probes.merge!(plan["values"]) if plan["values"]
      left_to_coverage(absolute, plan["unprobed"]) if plan["unprobed"]
      # Ruby's Coverage reads the lines left to it, and a program its own, only
      # from a file compiled here.
      iseq = @kept.load(path, source, text, file_plan_at(file)) if @kept && !plan["unprobed"] && !SharedCoverage.program?
      iseq ||= RubyVM::InstructionSequence.compile(LoadTime.apply_edits(source, edits), path, path, 1)
      @compiled[absolute] = true
      iseq
    rescue SyntaxError, StandardError => error
      # Measuring must never break the program: this file loads unmodified,
      # and everything only a probe could have proven there is declared.
      uninstrumented(
        absolute,
        "Supercov could not compile this file with its probes (#{error.class}: #{error.message.to_s.lines.first.to_s.strip}), so it was measured through Ruby's Coverage module alone",
      )
      nil
    end

    # A file Supercov puts nothing into, as an earlier run compiled it, or nil
    # where Ruby is to load it: a measured file is Coverage's to report where
    # it carries no probes, and a program that started Coverage is to find
    # every file it would.
    def kept(path)
      return nil if @kept.nil? || SharedCoverage.program? || !Loader.kept_here?

      absolute = realpath(path)
      # The runtime is at another place each run.
      return nil if absolute.nil? || @planned.key?(absolute) || absolute.start_with?(OWN)

      @kept.load(path, File.binread(path))
    rescue StandardError
      nil
    end

    # One file carries no insertions, because compiling it with them failed
    # or because the run asked for it to be left alone. Ruby loads and
    # measures the untouched source instead, and what only its probes prove is
    # declared.
    def uninstrumented(absolute, reason)
      return if absolute.nil? || !@planned.key?(absolute) || @unprobed_files[absolute]

      @unprobed_files[absolute] = true

      # Its lines are Coverage's to report now, phase by phase, and a one-shot
      # line goes to the first test that runs it.
      @stdlib_every_phase = true
      record("t" => "lines", "mode" => "first")

      plan = file_plan(@planned[absolute], detail: true)
      # Only what a probe would have proven is declared: Ruby still applies
      # Coverage to the untouched source, so its lines stay measured and keep
      # their place in the total.
      debug("#{relative(absolute)}: #{reason}")
      only_probed(plan, absolute).each do |id|
        limitation("ruby-file-not-instrumented", reason, relative(absolute), id)
      end
      declare_uncountable_lines_for(absolute, plan["lines"])
    end

    # What a file's probes prove and no statement Ruby counts a line of
    # implies: statements that share a line, functions, branches, decisions.
    def only_probed(plan, absolute)
      # Implications whose statement Ruby's own line table observes still
      # hold in an untouched file; those behind a probe do not, and nor do
      # those of a statement on a line this interpreter never counts (3.3
      # has no line event for `case ... in`, `x = begin` and the like).
      stub = begin
        Coverage.line_stub(absolute)
      rescue StandardError
        []
      end
      line_owned = plan["lines"].filter_map { |line, id| [id, true] unless stub[line - 1].nil? }.to_h
      implied = plan["implied"].flat_map do |id, by|
        next [] unless line_owned[id]

        (by["hits"] || []) + (by["decisions"] || []).map { |decision| decision["outcome"] }
      end
      (plan["probed"] - implied).flat_map do |id|
        obligation = obligation_of(id)
        # A decision goes with its outcome's branch.
        obligation.end_with?(":outcome") ? [obligation, obligation.delete_suffix(":outcome")] : [obligation]
      end.uniq
    end

    # A point is its own obligation; an alternative belongs to its branch.
    def obligation_of(id)
      id.count(":") >= 3 ? id.rpartition(":").first : id
    end

    # A statement in a Ractor block takes no probe: Coverage's one-shot line
    # reports it, phase by phase, to the first test that runs it.
    def left_to_coverage(absolute, lines)
      @unprobed_lines[absolute] = lines
      @stdlib_every_phase = true
      record("t" => "lines", "mode" => "first")
      lines.each_value do |id|
        limitation(
          "ruby-line-not-countable",
          "Ruby #{RUBY_VERSION} records no line event for this statement's first line, and inside a Ractor block no probe can stand in for it",
          relative(absolute),
          id,
        )
      end
    end

    def realpath(path)
      cached = @realpath_cache[path]
      return cached unless cached.nil?

      resolved = begin
        File.realpath(path)
      rescue SystemCallError
        false
      end
      @realpath_cache[path] = resolved
      resolved
    end

    # `absolute` relative to the project when it is a file the plan measures.
    def measured_file(absolute)
      file = relative(absolute)
      file if file && @files.key?(file)
    end

    def relative(absolute)
      return nil unless absolute

      @saw_file = true
      root = [@root, @source_root].compact.find { |candidate| absolute.start_with?(candidate + "/") }
      if root.nil? && @in_container
        return @container_map ? mapped_relative(absolute) : container_relative(absolute)
      end
      return nil unless root

      relative = absolute[(root.length + 1)..]
      # A file of the copy under the checkout is the copy's, not a path of
      # the checkout's own.
      return nil unless root == @root || @files.key?(relative)

      @matched_file = true
      relative
    end

    # A Dockerfile copies the copy's files to a path of its own, and may move
    # them (`COPY backend/lib/ ./lib/`): an image file and a planned file that
    # end alike, a directory and the name at least, give the image's prefix
    # for the copy's. The pair is taken only if at least three of the planned
    # files under that prefix (all, when fewer) are at their places in the
    # image too: one generic name, a gem's `version.rb`, is never taken for
    # the project's.
    def container_relative(absolute)
      parts = absolute.split("/")
      @files.each_key do |relative|
        planned = relative.split("/")
        next unless planned.last == parts.last

        shared = 0
        shared += 1 while shared < [parts.size, planned.size].min && parts[-1 - shared] == planned[-1 - shared]
        next if shared < 2

        image_prefix = parts[0...-shared].join("/")
        copy_prefix = planned[0...-shared].join("/")
        next if @container_tried[[image_prefix, copy_prefix]]

        @container_tried[[image_prefix, copy_prefix]] = true
        under = @files.keys.select { |name| copy_prefix.empty? || name.start_with?(copy_prefix + "/") }.first(64)
        need = [3, under.size].min
        next if need.zero?
        next unless under.count { |name| File.file?(File.join(image_prefix, name.delete_prefix(copy_prefix).delete_prefix("/"))) } >= need

        @container_map = [image_prefix, copy_prefix]
        @matched_file = true
        return relative
      end
      nil
    end

    def mapped_relative(absolute)
      image_prefix, copy_prefix = @container_map
      return nil unless absolute.start_with?(image_prefix + "/")

      rest = absolute[(image_prefix.length + 1)..]
      relative = copy_prefix.empty? ? rest : "#{copy_prefix}/#{rest}"
      return nil unless @files.key?(relative)

      @matched_file = true
      relative
    end

    # -- identity -----------------------------------------------------------

    # The phase a probe attributes to: the thread's own phase when a runner
    # drives tests on several threads, else the process-wide current phase
    # (threads a test spawns inherit that).
    def current_context
      Thread.current[:__supercov_context] || @context
    end

    # Enter a test phase (nil for background). Flushes the stdlib coverage
    # delta accumulated for the phase that ends and starts a fresh window.
    # Stdlib counters are process-wide, so a delta collected while another
    # thread is mid-phase belongs to no single test: it goes to the run's
    # background and the run says so. Probe hits stay exact per thread.
    def switch(identity)
      @mutex.synchronize do
        @value_skip.clear
        thread = Thread.current
        ending = thread[:__supercov_context] || @context
        # A thread that joins another's phase ends nothing of it.
        settle_loops(ending) if thread[:__supercov_context] || others_active(thread).empty?
        if identity.nil?
          sample(thread, ending)
          @context = 0
          thread[:__supercov_context] = nil
          @active_threads.delete(thread)
          leave(ending)
        else
          context = @next_context
          @next_context += 1
          stored = {
            "worker" => identity[:worker] || @worker,
            "test" => identity[:test],
            "retry" => identity[:retry].to_i,
            "phase" => identity[:phase],
          }
          @identities[context] = stored
          # Declared before any thread can read it: a thread with no phase of
          # its own reads the process-wide one without this lock, and one that
          # read it first recorded under a context the evidence had not
          # declared yet (Campfire's system tests, a Puma request beside an
          # Action Cable thread), and the run could not be published.
          sample(thread, ending, false, context, stored)
          @context = context
          thread[:__supercov_context] = context
          @active_threads[thread] = context
          leave(ending, context)
          hook_assertions if identity[:phase] == "call"
        end
        route
        @context
      end
    end

    # What is kept of a context goes once no thread is in it. Its tables,
    # empty by now, serve `following`: growing them again for every phase cost
    # more than storing into them.
    def leave(ending, following = nil)
      return if ending.zero? || @active_threads.value?(ending)

      sheet = @sheets.delete(ending)
      if sheet && following
        sheet[3].clear
        @sheets[following] = sheet
      end
      @identities.delete(ending)
      @asserted.delete(ending) unless @asserted.empty?
      @seen_hits.delete(ending) unless @seen_hits.empty?
      return if @probes.empty?

      @value_bits.delete(ending)
      @values_done.delete(ending)
      @value_counts.delete(ending)
    end

    # Write what `context` stored since its last boundary, which its first
    # assertion (`asserted`) or the next phase (`starting`, as `identity`)
    # ends. Stdlib counters are process-wide, so a delta collected while
    # another thread is mid-phase belongs to no single test: it goes to the
    # run's background and the run says so. Probe hits stay exact per thread.
    def sample(thread, context, asserted = false, starting = 0, identity = nil)
      others = others_active(thread)
      if !others.empty? && coverage_alone? && !one_attempt?([context, *others])
        limitation(
          "ruby-concurrent-test-phases",
          "tests ran concurrently in threads; what Ruby's Coverage observed while phases overlapped is attributed to the run, not to a test (probe observations stay exact)",
        )
        collect_stdlib(0)
      else
        collect_stdlib(context)
      end
      write_boundary(context, asserted, starting, identity)
    end

    NO_CONTEXTS = [].freeze

    # The phases other threads are in.
    def others_active(thread)
      threads = @active_threads
      return NO_CONTEXTS if threads.empty? || (threads.size == 1 && threads.key?(thread))

      threads.filter_map { |other, ctx| ctx if other != thread && ctx != 0 && other.alive? }
    end

    # What a context's probes stored since its last boundary, its loops and
    # skippable right sides under way, the evaluations it saw condition by
    # condition, and those still open.
    def sheet(context)
      @sheets[context] || @seen_lock.synchronize { @sheets[context] ||= [{}, {}, {}, {}] }
    end

    # Point the probes' tables at the sheet of the one context every thread
    # runs in, or, while threads run tests of their own side by side, at a
    # stand-in that asks which thread stores: each test's probes stay its own
    # either way.
    def route
      threads = @active_threads
      together = threads.empty? || (threads.size == 1 && threads.value?(@context)) || threads.all? { |thread, context| context == @context || !thread.alive? }
      # A thread may have stored since the boundary emptied `HITS`.
      unless HITS.empty?
        stored = sheet(@sheets.key?(@owner) ? @owner : @context)[0]
        take_hits.each { |number| stored[number] = true }
      end
      @owner = @context
      if together
        sheet = sheet(@context)
        $__supercov_hits = HITS
        $__supercov_loop = sheet[1]
        $__supercov_open = sheet[3]
      else
        $__supercov_hits = @apart
        $__supercov_loop = @loops_by_thread
        $__supercov_open = @open_by_thread
      end
      @together = together
    end

    # What a probe says while threads run tests side by side.
    def store(number)
      sheet(current_context)[0][number] = true
    end

    # What was stored since the last boundary, its slots empty again.
    def take_hits
      numbers = HITS.shift(HITS.size)
      SEEN.clear
      size = numbers.size
      # Emptying a whole array takes as long as emptying a few of its slots
      # one by one.
      if size > LOADED.size * FEW
        LOADED.each { |slots| slots.fill(nil) }
        return numbers
      end
      index = 0
      while index < size
        number = numbers[index]
        BLOCKS[number >> BLOCK_BITS][number & SLOT] = nil
        index += 1
      end
      numbers
    end

    # Whether phases are of one test attempt at most, counting a request that
    # named no test as no attempt's: a suite's own test and the requests it
    # makes to a server the suite runs in a thread, which the report gives to
    # that test by time. Their lines are that test's either way.
    def one_attempt?(contexts)
      contexts.filter_map do |ctx|
        identity = @identities[ctx]
        [identity["worker"], identity["test"], identity["retry"]] if identity && identity["worker"] != Requests::REQUEST_WORKER
      end.uniq.size <= 1
    end

    # The first assertion of a call phase. The stdlib delta the phase has
    # accumulated is sampled into it, then the marker says everything the
    # phase recorded so far ran before an assertion; the report links it to
    # that assertion once the phase passes. Sampling once keeps the cost to
    # one `Coverage.result` per test: later assertions cost a hash lookup.
    def assertion
      context = current_context
      return if context.zero? || @asserted[context]

      @mutex.synchronize do
        return if @asserted[context]

        identity = @identities[context]
        return if identity.nil? || identity["phase"] != "call"

        @asserted[context] = true
        sample(Thread.current, context, true)
      end
    end

    # Where in the test an assertion ran, so an assertion map can tell one
    # site from another. Ruby backtraces carry no column, so this reports the
    # file and line only; the report resolves the column against the syntax
    # inventory Supercov captured before the run, and a frame that is not an
    # inventoried site matches nothing rather than inventing a witness.
    #
    # Recorded once per site per test: the first sighting pays for the caller
    # scan and one write, later ones a hash lookup. Only the call phase is
    # reported, because setup and teardown assertions witness no test.
    #
    # Each assertion library reaches the runtime through one method: every
    # Minitest assert_*/refute_* ends in `assert`, every RSpec expectation in
    # `to`/`not_to`, every test-unit assertion runs inside `_wrap_assertion`.
    # Prepending to the module reaches the classes that already include it.
    ASSERTION_METHODS = {
      "Minitest::Assertions" => %i[assert],
      "RSpec::Expectations::ExpectationTarget" => %i[to not_to to_not],
      "Test::Unit::Assertions" => %i[_wrap_assertion],
    }.freeze

    # Hooked when a call phase starts rather than at install, so a library
    # loaded late -- Cucumber pulls rspec-expectations in with its World --
    # is still caught; a hooked library costs one hash lookup per phase.
    def hook_assertions
      # A library comes with files of its own.
      features = $LOADED_FEATURES.size
      return if features == @hooked_features || @assertion_hooks.size == ASSERTION_METHODS.size

      @hooked_features = features

      ASSERTION_METHODS.each do |name, methods|
        next if @assertion_hooks[name] || !Object.const_defined?(name)

        owner = Object.const_get(name)
        hook = Module.new do
          methods.each do |method_name|
            # Written out as a method of its own: one a block defines costs
            # each assertion three times as much.
            module_eval(<<~RUBY, __FILE__, __LINE__ + 1)
              def #{method_name}(...)
                runtime = ::Supercov.runtime
                runtime.assertion
                begin
                  super
                rescue ::Exception => error # rubocop:disable Lint/RescueException
                  runtime.without_own_frames(error)
                  raise
                end
              end
            RUBY
          end
        end
        owner.prepend(hook)
        @assertion_hooks[name] = true
      end
    end

    # A failed assertion passes through the method hooked above, so its
    # backtrace held a frame of this file between the library's and the
    # test's. Minitest names a failure by the first frame that is not its
    # own: `CryptoTest#test_compares [.supercov/…/supercov_runtime.rb:818]`
    # for `[test/crypto_test.rb:15]`. The frame is taken out before anything
    # reads the backtrace, with any other frame of the runtime's own
    # directory. Ruby 3.4 keeps the locations when given them.
    def without_own_frames(error)
      own = "#{File.dirname(File.expand_path(__FILE__))}/"
      locations = error.backtrace_locations
      if locations && RUBY_VERSION >= "3.4"
        # A method defined from text has a path and no absolute path.
        kept = locations.reject { |location| (location.absolute_path || location.path).to_s.start_with?(own) }
        error.set_backtrace(kept) if kept.size != locations.size
        return
      end
      frames = error.backtrace
      return if frames.nil?

      kept = frames.reject { |frame| frame.start_with?(own) }
      error.set_backtrace(kept) if kept.size != frames.size
    rescue StandardError
      nil
    end

    # The identity of the phase this thread runs in, or nil for background.
    def current_identity
      @identities[current_context]
    end

    # The phase this thread entered itself, else the one the process was
    # started in by a test (SUPERCOV_CONTEXT). Not another thread's: a
    # server's request threads share the process-wide phase, and a request
    # read as the test another thread was serving ran as no one's once that
    # thread left it.
    attr_accessor :inherited_identity

    def own_identity
      context = Thread.current[:__supercov_context]
      context ? @identities[context] : @inherited_identity
    end

    def child_environment
      identity = @identities[current_context]
      return {} if identity.nil?

      { CONTEXT_ENV => [Marshal.dump(identity)].pack("m0") }
    end

    # How each phase of a test attempt ended: `[phase, outcome, xfail]` each.
    # `file` is where the runner says the test is defined. Assertion maps
    # select tests by source file and name, and a runner identity alone
    # ("CalcTest#test_x", "spec/m_spec.rb[1:1]") is not a path. Adapters that
    # cannot name the file leave it nil and the report falls back to deriving
    # one from the identity.
    def outcome(worker, test, retry_index, phases, runner, file = nil, tags = nil, title = nil)
      @mutex.synchronize do
        ensure_transport
        number = attempt(worker, test, retry_index.to_i)
        json = +%({"t":"outcome","n":#{number},"runner":"#{runner}","phases":[)
        # Words of the adapters' own: nothing in them to escape.
        index = 0
        while (phase, outcome, xfail = phases[index])
          json << "," if index > 0
          json << %(["#{phase}","#{outcome}",#{xfail ? true : false}])
          index += 1
        end
        json << "]"
        if file
          json << %(,"file":)
          Encode.string(file, json)
        end
        json << %(,"tags":#{Encode.json(tags)}) if tags && !tags.empty?
        json << %(,"title":#{Encode.json(title)}) if title.is_a?(String) && !title.empty?
        @transport.write_json(json << "}")
      end
    end

    # The number the evidence file knows a test attempt by, named there the
    # first time. Called once the file is open: a forked child's names them
    # afresh.
    def attempt(worker, test, retry_index)
      last = @attempt
      return last[3] if last && last[1] == test && last[2] == retry_index && last[0] == worker

      number = @attempts
      @attempts += 1
      json = +%({"t":"test","n":#{number},"retry":#{retry_index},"worker":)
      Encode.string(worker, json)
      json << %(,"test":)
      Encode.string(test, json)
      @transport.write_json(json << "}")
      @attempt = [worker, test, retry_index, number]
      number
    end

    # -- stdlib coverage deltas ---------------------------------------------

    def collect_stdlib(context, final: false)
      collect_observations(context, final)
      flush_hits
    end

    NONE = [].freeze

    # What `context`'s probes stored since its last boundary, as the numbers
    # they are: what each proves is the reader's to work out, once per run
    # rather than once per test here.
    def write_boundary(context, asserted = false, starting = 0, identity = nil)
      sheet = sheet(context)
      stored = sheet[0]
      numbers = @together && context == @context && !HITS.empty? ? take_hits : NONE
      unless stored.empty?
        # The probes move to an empty table before this one is read.
        sheet[0] = {}
        numbers += stored.keys
      end
      evaluations = sheet[2]
      if evaluations.empty?
        evaluations = NONE
      else
        sheet[2] = {}
        evaluations = evaluations.keys
      end
      return if !asserted && identity.nil? && numbers.empty? && evaluations.empty?

      # A phase that starts names what ends only where it left something.
      context = 0 if !asserted && numbers.empty? && evaluations.empty?
      ensure_transport
      evaluations = write_long(context, evaluations) if !evaluations.empty? && evaluations.max > LONGEST_EVALUATION
      if numbers.size > NUMBERS_PER_RECORD
        *before, numbers = numbers.each_slice(NUMBERS_PER_RECORD).to_a
        before.each { |slice| @transport.write_boundary(context, slice, NONE, false, 0, 0, 0, 0) }
      end
      if identity
        number = attempt(identity["worker"], identity["test"], identity["retry"])
        @transport.write_boundary(context, numbers, evaluations, asserted, starting, now_ms, number, Transport::PHASES.fetch(identity["phase"]))
      else
        @transport.write_boundary(context, numbers, evaluations, asserted, 0, 0, 0, 0)
      end
    end

    LONGEST_EVALUATION = (1 << 64) - 1

    # The evaluations of a decision too long for eight bytes go as text;
    # gives the others back.
    def write_long(context, evaluations)
      long, short = evaluations.partition { |evaluation| evaluation > LONGEST_EVALUATION }
      written = long.map do |evaluation|
        above = evaluation >> 32
        "#{evaluation & 0xffff_ffff}:#{(above >> 1).to_s(4).reverse}:#{above & 1}"
      end
      record("t" => "evaluations", "ctx" => context, "k" => written)
      short
    end

    # A record holds 4 MiB at most, and a number is six bytes at most.
    NUMBERS_PER_RECORD = 500_000

    def collect_observations(context, final)
      # Ruby 3.4+ probes every statement of an instrumented file, so reading
      # Coverage -- a hash of every file it tracks, gems included, at every
      # phase boundary -- adds nothing for them. It is read per phase only
      # once a measured file has been loaded without probes, and always at
      # exit for whatever remains.
      return unless final || @stdlib_every_phase || features_without_probes?

      # The program's own Coverage calls -- SimpleCov's `Coverage.result` as
      # the tests end stops it -- reach only its view (`SharedCoverage`).
      result = SharedCoverage.take
      result.each do |path, data|
        next unless @planned.key?(path)

        # A file compiled with probes has every statement probed, test by
        # test; its oneshot lines would only credit the run with them again.
        lines = @compiled[path] ? @unprobed_lines[path] : lines_of(path)
        next if lines.nil?

        (data[:oneshot_lines] || []).each do |line|
          id = lines[line]
          hit(context, id) if id
        end
      end
    end

    # -- observations -------------------------------------------------------

    # First sightings are queued per context and written at the next
    # boundary as one record (see flush_hits): a test reaches hundreds of
    # statements, and a record apiece cost more than the tests themselves.
    def hit(context, id)
      seen = @seen_hits[context] ||= {}
      return if seen[id]

      @seen_lock.synchronize do
        return if seen[id]

        seen[id] = true
        (@pending_hits[context] ||= []) << id
      end
    end

    # Whether a measured file was required without passing through the
    # probe compiler (loaded before the hook, or by a loader that bypasses
    # it). Checked only when the loaded-features list has grown.
    def features_without_probes?
      features = $LOADED_FEATURES
      return false if features.size == @features_seen

      fresh = features[@features_seen..] || []
      @features_seen = features.size
      fresh.each do |feature|
        absolute = realpath(feature)
        next unless absolute && @planned.key?(absolute) && !@compiled[absolute]

        @stdlib_every_phase = true
      end
      @stdlib_every_phase
    end

    # The queued hits, one record per context; each id is named once per
    # process and numbered after that.
    def flush_hits
      return if @pending_hits.empty? && @pending_values.empty?

      pending, values = @seen_lock.synchronize do
        taken = [@pending_hits, @pending_values]
        @pending_hits = {}
        @pending_values = {}
        taken
      end
      return if pending.empty? && values.empty?

      # Open (or, in a forked child, reopen) the evidence file first: that
      # decides which numbers the file has already named.
      ensure_transport
      pending.each do |context, ids|
        fresh = []
        numbers = ids.map do |id|
          @id_numbers[id] ||= begin
            fresh << id
            @id_numbers.size
          end
        end
        record("t" => "ids", "first" => @id_numbers.size - fresh.size, "names" => fresh) unless fresh.empty?
        # Integers only: written without the encoder, as each test has one.
        record_json(%({"t":"hits","ctx":#{Integer(context)},"n":[#{numbers.join(',')}]}))
      end
      # Value outcomes the same way: a record apiece cost a suite that runs
      # value probes in every test a third of its time.
      values.each do |context, bits|
        fresh = []
        numbers = bits.each_key.map do |id|
          @id_numbers[id] ||= begin
            fresh << id
            @id_numbers.size
          end
        end
        record("t" => "ids", "first" => @id_numbers.size - fresh.size, "names" => fresh) unless fresh.empty?
        record_json(%({"t":"cmps","ctx":#{Integer(context)},"n":[#{numbers.join(',')}],"o":[#{bits.values.join(',')}]}))
      end
    end

    def limitation(id, reason, file = nil, obligation = nil)
      key = [id, file, obligation]
      return if @limitations[key]

      @limitations[key] = true
      entry = { "t" => "limitation", "id" => id, "reason" => reason }
      entry["file"] = file if file
      entry["obligation"] = obligation if obligation
      record(entry)
    end

    # -- probe callbacks (the receiver bound to $__supercov) ----------------

    # Condition leaf: records the operand's truthiness and passes it through.
    #
    # An open evaluation is one integer at its decision's key: one more than
    # the last condition index it observed, and above that two bits per
    # condition (0 not evaluated, 1 false, 2 true). An integer, so observing a
    # condition allocates nothing. A condition that comes again before its
    # decision has an outcome starts an evaluation inside the open one (or one
    # an exception ended), which waits in the list at `~key`.
    def probe_condition(key, index, value)
      open = $__supercov_open
      state = open[key]
      if state.nil?
        state = 0
      elsif index < state & LAST_INDEX
        waiting = (open[~key] ||= [])
        waiting.shift if waiting.size >= MAX_OPEN_EVALUATIONS
        waiting << state
        state = 0
      end
      open[key] = (state & ~LAST_INDEX) | (index + 1) | ((value ? 2 : 1) << (2 * index + 16))
      value
    end

    LAST_INDEX = 0xffff

    # Decision outcome: closes the innermost open evaluation, whose number is
    # its key, then the outcome, then each condition's two bits.
    def probe_decision(key, value)
      open = $__supercov_open
      state = open[key]
      if state
        bits = state >> 16
        waiting = open[~key]
        open[key] = waiting && waiting.pop
      else
        bits = 0
      end
      sheet(current_context)[2][(bits << 33) | (value ? 1 << 32 : 0) | key] = true
      value
    end

    # -- infection probes ---------------------------------------------------
    #
    # A binary operator's receiver is wrapped in an Operand, whose operator
    # method computes the original value and, for each of the mutant gem's
    # mutants of that operator, whether the mutant's value would differ:
    # another operator over the same operands, the left or right operand
    # alone, `!l.eql?(r)` for `!=`. Another operator is computed only over
    # plain values, where it cannot run code with effects; anything else is
    # `unknown`.

    PLAIN = [NilClass, TrueClass, FalseClass, Integer, Symbol, String, Rational].freeze

    def plain_value?(value)
      return true if PLAIN.include?(value.class)

      value.instance_of?(Float) && value.finite? && !value.zero?
    end

    def same_value(left, right)
      return "unknown" unless plain_value?(left) && plain_value?(right)
      return "differs" unless left.class == right.class
      return "differs" if left.is_a?(String) && left.encoding != right.encoding

      left == right ? "same" : "differs"
    end

    def probe_operand(key, left)
      context = current_context
      return left if values_done?(context, key) || differed_everywhere?(context, key) || !value_turn(context, key)

      Operand.new(self, key, left)
    end

    # `String#<<` appends to its receiver: the one operator among plain
    # values with an effect beside its value.
    def effectful?(left, operator)
      operator.to_sym == :<< && left.is_a?(String)
    end

    # The values the mutant gem puts in place of a whole expression.
    SINGLETONS = { "true" => true, "false" => false, "nil" => nil }.freeze

    # A condition reads a value only for its truth.
    def compare(target, original, other)
      return (original ? true : false) == (other ? true : false) ? "same" : "differs" if target["condition"]

      same_value(original, other)
    end

    # Each kind's record id (`site#kind`), made once per probe.
    def value_ids(target)
      target["ids"] ||= target["kinds"].to_h { |kind| [kind, "#{target['site']}##{kind}"] }
    end

    # The original raised: what a mutant would have done is not known.
    def note_unknown(target, context)
      value_ids(target).each_value { |id| note_value(context, id, "unknown") }
    end

    def probe_binary(key, left, operator, right)
      target = @probes[key]
      context = current_context
      begin
        result = left.public_send(operator, right)
      rescue ::Exception
        note_unknown(target, context)
        raise
      end
      plain = plain_value?(left) && plain_value?(right)
      # An operand alone has the original's value only where the original
      # did nothing else.
      pure = !effectful?(left, operator)
      unless plain
        # No kind is compared over other values: unknown for the rest of
        # the test.
        note_unknown(target, context)
        note_values_done(context, key)
        return result
      end
      seen = value_bits(context)
      value_ids(target).each do |kind, id|
        # A test that saw a mutant's value differ has its verdict there.
        next if (seen[id] || 0) & DIFFERS != 0

        outcome =
          if SINGLETONS.key?(kind)
            plain && pure ? compare(target, result, SINGLETONS[kind]) : "unknown"
          elsif kind == "left"
            pure ? compare_operand(target, plain, result, left) : "unknown"
          elsif kind == "right"
            pure ? compare_operand(target, plain, result, right) : "unknown"
          elsif plain && pure && !effectful?(left, kind.delete_prefix("not:"))
            negate = kind.start_with?("not:")
            name = negate ? kind.delete_prefix("not:") : kind
            begin
              other = left.public_send(name, right)
              compare(target, result, negate ? !other : other)
            rescue StandardError
              "differs"
            end
          else
            "unknown"
          end
        note_value(context, id, outcome)
      end
      note_values_done(context, key) if settled?(target, seen)
      result
    end

    # An operand alone: a user's operator may have done something beside
    # giving its value, so only plain operands are compared by truth.
    def compare_operand(target, plain, result, operand)
      return same_value(result, operand) unless target["condition"]

      plain ? compare(target, result, operand) : "unknown"
    end

    # `cv`: an `if`/`unless` predicate that reads a variable, against the
    # mutant gem's `true` and `false` in its place.
    def probe_truth(key, value)
      context = current_context
      return value if values_done?(context, key) || differed_everywhere?(context, key) || !value_turn(context, key)

      target = @probes[key]
      truth = value ? true : false
      value_ids(target).each do |kind, id|
        note_value(context, id, truth == (SINGLETONS[kind] ? true : false) ? "same" : "differs")
      end
      if settled?(target, value_bits(context))
        note_values_done(context, key)
      else
        # The same truth again adds nothing: `Probe#cv` hands it back.
        skip_in(context, key, truth ? TRUTHY : FALSY)
      end
      value
    end

    # `mc`: a method call's receiver. A plain value is stood in for, so the
    # call reaches `probe_call_result`; anything else is the receiver
    # itself, and its call is not measured.
    def probe_call(key, receiver)
      context = current_context
      return receiver if values_done?(context, key) || differed_everywhere?(context, key) || !value_turn(context, key)
      return Call.new(self, key, receiver) if plain_value?(receiver)

      # Nothing more is learnt here in this test: a later plain receiver
      # could still differ, but `unknown` already keeps its mutants from
      # being called not infected.
      note_unknown(@probes[key], context)
      note_values_done(context, key)
      receiver
    end

    # A method of Ruby's own, which does nothing beside giving its value on
    # a plain receiver: not one a project defined or redefined. Asked once
    # per test, class and name: a method redefined within a test is seen in
    # the next.
    def builtin?(context, receiver, name)
      by_class = ((@builtins[context] ||= {})[receiver.class] ||= {})
      known = by_class[name]
      return known unless known.nil?

      by_class[name] =
        begin
          location = receiver.method(name).source_location
          location.nil? || location.first.start_with?("<internal:")
        rescue NameError
          false
        end
    end

    def probe_call_result(key, receiver, name, arguments)
      target = @probes[key]
      context = current_context
      begin
        result = receiver.public_send(name, *arguments)
      rescue ::Exception
        note_unknown(target, context)
        raise
      end
      known = arguments.all? { |argument| plain_value?(argument) } && builtin?(context, receiver, name)
      seen = value_bits(context)
      value_ids(target).each do |kind, id|
        # A test that saw a mutant's value differ has its verdict there.
        next if (seen[id] || 0) & DIFFERS != 0

        outcome =
          if !known then "unknown"
          elsif SINGLETONS.key?(kind) then compare(target, result, SINGLETONS[kind])
          elsif kind == "receiver" then compare(target, result, receiver)
          elsif !receiver.respond_to?(kind)
            # The mutant raises NoMethodError where the original gave a value.
            "differs"
          elsif builtin?(context, receiver, kind)
            begin
              compare(target, result, receiver.public_send(kind, *arguments))
            rescue StandardError
              "differs"
            end
          else
            "unknown"
          end
        note_value(context, id, outcome)
      end
      note_values_done(context, key) if settled?(target, seen)
      result
    end

    OUTCOME_BITS = { "same" => 1, "differs" => 2, "unknown" => 4 }.freeze
    DIFFERS = OUTCOME_BITS["differs"]
    # A kind that has differed, or met a value it could not compare, can no
    # longer be called not infected in this test.
    SETTLED = DIFFERS | OUTCOME_BITS["unknown"]

    def settled?(target, seen)
      value_ids(target).each_value.all? { |id| (seen[id] || 0) & SETTLED != 0 }
    end

    def value_bits(context)
      @value_bits[context] || @seen_lock.synchronize { @value_bits[context] ||= {} }
    end

    def note_value(context, id, outcome)
      seen = value_bits(context)
      bit = OUTCOME_BITS.fetch(outcome)
      return if (seen[id] || 0) & bit != 0

      @seen_lock.synchronize do
        bits = seen[id] || 0
        return if bits & bit != 0

        seen[id] = bits | bit
        @differed[id] = true if bit == DIFFERS
        pending = (@pending_values[context] ||= {})
        pending[id] = (pending[id] || 0) | bit
      end
    end

    attr_reader :value_skip

    # A probe every kind of which has differed in this context has nothing
    # left to find there: its call goes straight to the receiver.
    def values_done?(context, key)
      done = @values_done[context]
      !done.nil? && done.key?(key)
    end

    # A probe every kind of which has differed in some test of this process:
    # the mutants it links are infected whatever it records here, so it
    # records `unknown` for this test, which keeps the test a candidate of
    # each, and steps aside for the rest of the test without comparing.
    def differed_everywhere?(context, key)
      @everywhere[key] ||= value_ids(@probes[key]).each_value.all? { |id| @differed[id] }
      return false unless @everywhere[key]

      note_unknown(@probes[key], context)
      note_values_done(context, key)
      true
    end

    # How many evaluations of one probe a test compares: past them, what has
    # not differed yet is `unknown` there, and the probe steps aside. A loop
    # that runs a probe thousands of times then costs its first few, and a
    # suite whose every test runs the same code costs a few per test.
    VALUE_TURNS = 8

    def value_turn(context, key)
      counts = @value_counts[context] || @seen_lock.synchronize { @value_counts[context] ||= {} }
      turn = (counts[key] || 0) + 1
      counts[key] = turn
      return true if turn <= VALUE_TURNS

      seen = value_bits(context)
      value_ids(@probes[key]).each_value do |id|
        note_value(context, id, "unknown") if (seen[id] || 0) & DIFFERS == 0
      end
      note_values_done(context, key)
      false
    end

    def note_values_done(context, key)
      (@values_done[context] || @seen_lock.synchronize { @values_done[context] ||= {} })[key] = true
      skip_in(context, key, true)
    end

    # What `Probe` skips at `key` without a call here: `true` for every
    # value, TRUTHY or FALSY for a truth already recorded. Set only where no
    # thread can be in another context: `switch` empties the list whenever
    # that changes.
    TRUTHY = 1
    FALSY = 2

    def skip_in(context, key, mark)
      return if @mutex.owned?

      @mutex.synchronize do
        @value_skip[key] = mark if context == @context && @active_threads.each_value.all? { |each| each == context }
      end
    end

    # while/until predicate: a decision, and whether the loop goes into its
    # body or is left.
    def probe_while(key, value, enters)
      probe_decision(key, value)
      if (value ? true : false) != enters
        probe_loop_left(key)
      else
        $__supercov_loop[key] = true
      end
      value
    end

    # A while/until loop was left by its predicate: after no iteration, unless
    # it entered its body since it was last left.
    def probe_loop_left(key)
      loops = $__supercov_loop
      Supercov.hit(key) unless loops[key]
      loops[key] = false
      nil
    end

    # for-loop head: the next body probe decides between zero and entered.
    def probe_for(key, collection)
      loops = $__supercov_loop
      Supercov.hit(key + 1) if loops[key] == PENDING
      loops[key] = PENDING
      collection
    end

    # A for loop reached, and its body not yet.
    PENDING = 1

    # A loop reached for the last time in a phase and never entered ran zero
    # times, and a right side reached and never started was skipped; nothing
    # reaches either again to say so, so the phase's end does.
    def settle_loops(context)
      stored, loops = sheet(context)
      return if loops.empty?

      # A copy in one step: another thread may still be adding its own.
      loops.to_a.each { |key, state| stored[key + 1] = true if state == PENDING }
      loops.clear
    end

    # Operator assignment on a target that cannot be re-read: `pre` says it
    # was reached, `es` that its right side started. One reached whose right
    # side never started was a short-circuit; the check runs when it is next
    # reached and when the phase ends, so recursion inside the right side
    # cannot be mistaken for one.
    def probe_arrival(key)
      loops = $__supercov_loop
      Supercov.hit(key + 1) if loops[key] == PENDING
      loops[key] = PENDING
      nil
    end

    def probe_evaluation_started(key)
      $__supercov_loop[key] = false
      Supercov.hit(key)
      nil
    end

    # -- transport ----------------------------------------------------------

    def record(entry)
      ensure_transport
      @transport.write(entry)
    end

    def record_json(json)
      ensure_transport
      @transport.write_json(json)
    end

    def ensure_transport
      pid = Process.pid
      return if @transport && @transport_pid == pid

      # Two threads recording their first records at once each opened an
      # evidence file, and the phases one declared went to the file the
      # other then replaced: the run could not be published.
      @transport_lock.synchronize { open_transport(pid) unless @transport && @transport_pid == pid }
    end

    def open_transport(pid)
      # A forked child inherits the parent's Ruby objects; it must own its
      # own evidence file and re-declare the phase it is running inside.
      forked = !@transport_pid.nil?
      @transport&.close if forked
      worker = forked ? "#{@worker}-#{pid}" : @worker
      @worker = worker
      transport = Transport.new(@evidence_dir, worker, pid)
      # A forked child's evidence file names its ids and its tests afresh.
      if forked
        @id_numbers = {}
        @attempts = 0
        @attempt = nil
      end
      transport.write(
        "t" => "process",
        "v" => EVIDENCE_VERSION,
        "run" => @run_id,
        "pid" => pid,
        "worker" => worker,
        "ruby" => RUBY_VERSION,
        "executable" => RbConfig.ruby,
        "argv" => ARGV.dup,
        "lines" => "exact",
      )
      if forked && @context != 0 && (identity = @identities[@context])
        transport.write({ "t" => "test", "n" => 0 }.merge(identity.except("phase")))
        @attempts = 1
        transport.write_boundary(0, NONE, NONE, false, @context, now_ms, 0, Transport::PHASES.fetch(identity["phase"]))
      end
      # Seen by threads that do not take the lock only once it holds its
      # header.
      @transport = transport
      @transport_pid = pid
    end

    def close
      unmatched = @mutex.synchronize do
        return if @closed

        settle_loops(@context)
        @sheets.keys.each { |context| write_boundary(context) }
        collect_stdlib(@context, final: true)
        @closed = true
        @kept&.close(@plan_path)
        record("t" => "exit", "at" => now_ms)
        @transport&.close
        @worker == "main" && @saw_file && !@matched_file
      end
      return unless unmatched

      # Every file Ruby loaded lay outside the measured tree, which is what a
      # run reports as zero coverage without a word of explanation. Name the
      # root so the mismatch is visible.
      warn "[supercov] none of the files Ruby loaded lay under the measured root #{@root}"
    end

    def now_ms
      Process.clock_gettime(Process::CLOCK_REALTIME, :millisecond)
    end

    def debug(message)
      warn("[supercov:debug] #{message}") if DEBUG
    end
  end

  # The object bound to $__supercov. Method names are short because they are
  # spliced into user source; each forwards to the runtime.
  class Probe
    def initialize(runtime)
      @runtime = runtime
      @skip = runtime.value_skip
    end

    def c(key, index, value) = @runtime.probe_condition(key, index, value)
    def d(key, value) = @runtime.probe_decision(key, value)
    def w(key, value) = @runtime.probe_while(key, value, true)
    def u(key, value) = @runtime.probe_while(key, value, false)
    def z(key) = @runtime.probe_loop_left(key)
    def f(key, collection) = @runtime.probe_for(key, collection)
    def pre(key) = @runtime.probe_arrival(key)
    def es(key) = @runtime.probe_evaluation_started(key)

    # What a probe saw is a number from its own `key` on (`ruby_probes.rs`
    # says which is which).
    def t(key, value)
      Supercov.hit(key)
      value
    end

    def lp(key, inside) = ($__supercov_loop[key] = inside)

    def s(key)
      Supercov.hit(key)
      nil
    end

    # Value-context `&&`/`||`/`||=`/`&&=`: the left operand decides the branch.
    def l(key, left)
      Supercov.hit(left ? key : key + 1)
      left
    end

    # `&.`: the receiver decides which alternative ran.
    def n(key, value)
      Supercov.hit(value.nil? ? key + 1 : key)
      value
    end

    # Where a branch or method body would start when it has no statement.
    def hs(key)
      Supercov.hit(key)
      nil
    end

    # An exception taken by handler `index`, by a `rescue` modifier, or by
    # none; or the body completed.
    def h(key, index)
      Supercov.hit(key + 2 + index)
      nil
    end

    def hm(key, value)
      Supercov.hit(key + 1)
      value
    end

    def hm0(key)
      Supercov.hit(key + 1)
      nil
    end
    alias p hm0

    def ok(key, value)
      Supercov.hit(key)
      value
    end
    alias ok0 s

    def bo(key, left) = @skip[key] ? left : @runtime.probe_operand(key, left)
    def mc(key, receiver) = @skip[key] ? receiver : @runtime.probe_call(key, receiver)
    def cv(key, value)
      skip = @skip[key]
      skip == true || skip == (value ? Runtime::TRUTHY : Runtime::FALSY) ? value : @runtime.probe_truth(key, value)
    end
  end

  # Stands in for a probe table while threads run tests side by side: each
  # store goes to the sheet of the thread's own context.
  class ByThread
    def initialize(runtime, table)
      @runtime = runtime
      @table = table
    end

    def []=(key, value)
      @runtime.sheet(@runtime.current_context)[@table][key] = value
    end

    def [](key) = @runtime.sheet(@runtime.current_context)[@table][key]
  end

  # The receiver of a project that uses Ractors. A non-main Ractor cannot
  # read $__supercov, but it can call a module, and this one records only in
  # the main Ractor; elsewhere each probe gives back what it was given, as
  # the probe would, and records nothing. A Ractor is shareable, so MAIN can
  # be read from any of them.
  # A binary operator's receiver, standing in for it until the operator is
  # called (`Runtime#probe_operand`).
  class Operand < BasicObject
    def initialize(runtime, key, left)
      @runtime = runtime
      @key = key
      @left = left
    end

    %i[!= % & * ** + - / < << <= <=> == > >= >> ^ |].each do |operator|
      define_method(operator) { |right| @runtime.probe_binary(@key, @left, operator, right) }
    end
  end

  # A method call's plain receiver, standing in for it until the method is
  # called (`Runtime#probe_call`).
  class Call < BasicObject
    def initialize(runtime, key, receiver)
      @runtime = runtime
      @key = key
      @receiver = receiver
    end

    def method_missing(name, *arguments) = @runtime.probe_call_result(@key, @receiver, name, arguments)

    def respond_to_missing?(name, include_private = false) = @receiver.respond_to?(name, include_private)
  end

  module RactorSafe
    MAIN = Ractor.current

    def self.c(key, index, value) = MAIN.equal?(Ractor.current) ? $__supercov.c(key, index, value) : value
    def self.d(key, value) = MAIN.equal?(Ractor.current) ? $__supercov.d(key, value) : value
    def self.w(key, value) = MAIN.equal?(Ractor.current) ? $__supercov.w(key, value) : value
    def self.f(key, collection) = MAIN.equal?(Ractor.current) ? $__supercov.f(key, collection) : collection
    def self.u(key, value) = MAIN.equal?(Ractor.current) ? $__supercov.u(key, value) : value
    def self.z(key) = MAIN.equal?(Ractor.current) ? $__supercov.z(key) : nil
    # Every statement of a project that starts a Ractor comes here, so it is
    # `Supercov.hit` in this one call.
    def self.t(key, value)
      SEEN[key] ||= $__supercov_hits << key if MAIN.equal?(Ractor.current)
      value
    end

    def self.lp(key, inside) = MAIN.equal?(Ractor.current) ? $__supercov.lp(key, inside) : inside
    def self.l(key, left) = MAIN.equal?(Ractor.current) ? $__supercov.l(key, left) : left
    def self.pre(key) = MAIN.equal?(Ractor.current) ? $__supercov.pre(key) : nil
    def self.es(key) = MAIN.equal?(Ractor.current) ? $__supercov.es(key) : nil
    def self.s(key) = MAIN.equal?(Ractor.current) ? $__supercov.s(key) : nil
    def self.n(key, value) = MAIN.equal?(Ractor.current) ? $__supercov.n(key, value) : value
    def self.hs(key) = MAIN.equal?(Ractor.current) ? $__supercov.hs(key) : nil
    def self.h(key, index) = MAIN.equal?(Ractor.current) ? $__supercov.h(key, index) : nil
    def self.hm(key, value) = MAIN.equal?(Ractor.current) ? $__supercov.hm(key, value) : value
    def self.hm0(key) = MAIN.equal?(Ractor.current) ? $__supercov.hm0(key) : nil
    def self.p(key) = MAIN.equal?(Ractor.current) ? $__supercov.p(key) : nil
    def self.ok(key, value) = MAIN.equal?(Ractor.current) ? $__supercov.ok(key, value) : value
    def self.ok0(key) = MAIN.equal?(Ractor.current) ? $__supercov.ok0(key) : nil
    def self.bo(key, left) = MAIN.equal?(Ractor.current) ? $__supercov.bo(key, left) : left
    def self.mc(key, receiver) = MAIN.equal?(Ractor.current) ? $__supercov.mc(key, receiver) : receiver
    def self.cv(key, value) = MAIN.equal?(Ractor.current) ? $__supercov.cv(key, value) : value

    # What a Ractor runs is not recorded, and the first one each file starts
    # says so: against that file when it is measured source, for the run when
    # a test starts it.
    module Started
      def new(...)
        runtime = MAIN.equal?(Ractor.current) && Supercov.runtime
        runtime&.limitation(
          "ruby-ractor-unrecorded",
          "code run inside a non-main Ractor is not recorded: a Ractor cannot reach Supercov's evidence, so what only a Ractor ran reads as not executed",
          runtime.measured_file(caller_locations(1, 1).first&.absolute_path),
        )
        super
      end
    end
  end

  module Loader
    def load_iseq(path)
      runtime = Supercov.runtime
      if runtime && !runtime.closed
        compiled = runtime.compile(path) || runtime.kept(path)
        return compiled if compiled
      end
      defined?(super) ? super : nil
    end

    # Whether a file may be loaded as an earlier run compiled it: not where a
    # library's own `load_iseq` is in the way, which may rewrite the source.
    # Bootsnap's only compiles it, and is off here (see `ruby_run.rs`).
    def self.kept_here?
      method = RubyVM::InstructionSequence.singleton_class.instance_method(:load_iseq)
      while method
        owner = method.owner
        return false unless owner.equal?(Loader) || @copies.include?(owner) || owner.name.to_s.start_with?("Bootsnap::")

        method = method.super_method
      end
      true
    end
    @copies = []

    def self.copy = Loader.dup.tap { |copy| @copies << copy }

    # Put the hook in front of Ruby's loader and keep it there. A library
    # that prepends its own `load_iseq` later runs before this one, and one
    # that compiles the file itself never reaches it: Bootsnap 1.26.1 does
    # that on every setup, its compile cache on or off, and a Rails app's
    # files then ran without probes. Whatever is prepended after this hook
    # gets a fresh copy of it on top (a module already in the chain is not
    # moved), and the files Supercov does not measure go on to it.
    def self.install
      target = RubyVM::InstructionSequence.singleton_class
      target.prepend(Loader)
      target.define_singleton_method(:prepend) do |*modules|
        result = super(*modules)
        # `super`, Module#prepend itself: the copy goes on top without
        # coming back here.
        super(Loader.copy) if modules.any? { |mod| mod.method_defined?(:load_iseq) || mod.private_method_defined?(:load_iseq) }
        result
      end
    end
  end

  # Runner adapters attach when their classes finish defining.
  module Attach
    # Each runner's class whose end installs its adapter.
    ADAPTERS = {
      "RSpec::Core::Example" => ["supercov_rspec", :RSpecAdapter],
      "Minitest::Test" => ["supercov_minitest", :MinitestAdapter],
      "Test::Unit::TestCase" => ["supercov_testunit", :TestUnitAdapter],
      "Cucumber::Runtime" => ["supercov_cucumber", :CucumberAdapter],
    }.freeze

    def self.install(runtime)
      tracer = TracePoint.new(:end) { |tp| adapt(runtime, tp.self.name) }
      tracer.enable
      # A runner loaded before this runtime (`ruby -rhelper`: a command
      # line's `-r` loads before RUBYOPT's) ended its class before the
      # tracer was on.
      ADAPTERS.each_key { |name| adapt(runtime, name) if loaded?(name) }
    end

    def self.adapt(runtime, name)
      file, adapter = ADAPTERS[name]
      return unless file

      require_relative file
      Supercov.const_get(adapter).install(runtime)
    rescue StandardError => error
      runtime.limitation("ruby-runner-adapter-failed", "runner adapter failed to install: #{error.class}: #{error.message}")
    end

    # Defined, without loading anything an autoload would.
    def self.loaded?(name)
      scope = Object
      name.split("::").all? do |part|
        next false if scope.autoload?(part) || !scope.const_defined?(part, false)

        scope = scope.const_get(part, false)
      end
    end
  end

  # A server's requests, each run as the browser test that sent it: the
  # Playwright runtime names the test in a header on the page's own requests
  # and the request fixture's, and in a cookie on the app's host.
  module Requests
    SCOPE_HEADER = "HTTP_X_SUPERCOV_SCOPE"
    SCOPE_COOKIES = %w[__supercov_scope __supercov_scope_site].freeze
    # The worker a request that names no test is recorded under: numbered
    # within its process, and given by the report to the test that was
    # running when it came, if only one was.
    REQUEST_WORKER = "supercov-request"

    @requests = 0
    @lock = Mutex.new

    # Percent-decoding of a query string's or cookie's value. `uri` is not
    # loaded for it: this runs before Bundler, and loading a default gem here
    # clashes with the version an application's Gemfile pins.
    def self.unescape(value)
      value.tr("+", " ").gsub(/%([0-9A-Fa-f]{2})/) { Regexp.last_match(1).hex.chr }
    end

    # The test a Rack environment names, as a phase identity, or nil.
    def self.identity(env)
      encoded = env[SCOPE_HEADER]
      if encoded.nil? || encoded.empty?
        env["HTTP_COOKIE"].to_s.split(";").each do |part|
          name, value = part.strip.split("=", 2)
          if SCOPE_COOKIES.include?(name) && value && !value.empty?
            encoded = unescape(value)
            break
          end
        end
      end
      return nil if encoded.nil? || encoded.empty?

      values = encoded.split("&").to_h { |pair| pair.split("=", 2).map { |part| unescape(part.to_s) } }
      return nil unless values["v"] == "1" && !values["t"].to_s.empty? && !values["w"].to_s.empty?

      { worker: "playwright:#{values["w"]}", test: values["t"], retry: Integer(values["a"] || "0", exception: false) || 0, phase: "call" }
    rescue ArgumentError
      nil
    end

    # The phase a parent process ran in, from SUPERCOV_CONTEXT: a Ruby
    # parent's identity, or a JavaScript parent's carrier -- base64url JSON
    # holding a Playwright test's scope, or none outside a test.
    def self.inherited(value)
      unless value.start_with?("ey")
        identity = Marshal.load(value.unpack1("m0"))
        raise TypeError, "identity is not a Hash" unless identity.is_a?(Hash)

        return identity
      end
      # Read without `json`, for the reason `unescape` gives: the carrier's
      # ids are plain strings and its retry a number.
      carrier = value.tr("-_", "+/").unpack1("m").force_encoding(Encoding::UTF_8)
      raise TypeError, "not a Supercov carrier" unless carrier.start_with?('{"version":1')

      field = ->(name) { carrier[/"#{name}":"([^"\\]*)"/, 1] }
      return nil unless carrier.include?('"scope":')

      worker, test = field.call("workerId"), field.call("testId")
      raise TypeError, "the carrier's scope names no test" unless worker && test

      { "worker" => "playwright:#{worker}", "test" => test, "retry" => carrier[/"retry":(\d+)/, 1].to_i, "phase" => "call" }
    end

    # Run the block as the test the request names. A request that names no
    # test runs as a numbered request of its own, unless this thread already
    # runs as a test's or a request's: a framework's entry point under a
    # server that was hooked too, or a server a test started.
    def self.serve(runtime, env)
      identity = identity(env)
      current = runtime.own_identity
      if identity.nil?
        return yield unless current.nil?

        number = @lock.synchronize { @requests += 1 }
        identity = { worker: REQUEST_WORKER, test: number.to_s, retry: 0, phase: "call" }
      elsif current && current["worker"] == identity[:worker] && current["test"] == identity[:test] && current["retry"] == identity[:retry]
        return yield
      end
      runtime.switch(identity)
      begin
        yield
      ensure
        if current
          runtime.switch(worker: current["worker"], test: current["test"], retry: current["retry"], phase: current["phase"])
        else
          runtime.switch(nil)
        end
      end
    end

    def self.hook(runtime, owner, method, &environment)
      return if owner.instance_variable_get(:@__supercov_requests)

      owner.instance_variable_set(:@__supercov_requests, true)
      owner.prepend(Module.new do
        define_method(method) do |*args, **kwargs, &block|
          env = environment.call(*args)
          next super(*args, **kwargs, &block) unless env

          Supercov::Requests.serve(runtime, env) { super(*args, **kwargs, &block) }
        end
      end)
    end

    def self.install(runtime)
      tracer = TracePoint.new(:end) do |tp|
        case tp.self.name
        when "Rails::Engine", "Sinatra::Base"
          hook(runtime, tp.self, :call) { |env| env }
        when "Puma::Server"
          hook(runtime, tp.self, :handle_request) { |client, *| client.env if client.respond_to?(:env) }
        when "WEBrick::HTTPServer"
          # WEBrick requests are not Rack environments: read their headers.
          hook(runtime, tp.self, :service) do |request, *|
            { SCOPE_HEADER => request["x-supercov-scope"], "HTTP_COOKIE" => request["cookie"] }
          end
        end
      rescue StandardError => error
        runtime.limitation("ruby-request-adapter-failed", "request adapter failed to install: #{error.class}: #{error.message}")
      end
      tracer.enable
    end
  end

  # Ruby has one Coverage per process, and this runtime starts it before any
  # application code. A program that uses Coverage itself -- SimpleCov, or a
  # tool that starts it in a child process it spawns -- must find it as it
  # would without Supercov: idle until the program starts it, with the modes
  # it asked for, holding only what ran since, and cleared, suspended or
  # stopped for the program alone. So the program gets a view of its own.
  # Every read of the real Coverage clears it and adds what it returned to
  # each view that is running; a file compiled before the program started
  # its view is not in it, as Ruby measures only files compiled after
  # `Coverage.start`. A mode the program asks for that the real Coverage
  # lacks restarts it with both.
  module SharedCoverage
    REAL = %i[setup resume result].to_h { |name| [name, Coverage.singleton_class.instance_method(name)] }.freeze
    MODES = %i[lines branches methods oneshot_lines eval].freeze

    class << self
      attr_accessor :on_restart

      # Supercov's own view, started once, before the program's code.
      def install(modes)
        @lock = Thread::Mutex.new
        @modes = modes
        @own = { modes: modes, acc: {}, seen: {} }
        @user = nil
        REAL[:setup].bind_call(Coverage, modes)
        REAL[:resume].bind_call(Coverage)
        Coverage.singleton_class.prepend(Facade)
      end

      # What ran since Supercov's previous read, in the modes it started.
      def take
        locked do
          if @user.nil? && @own[:acc].empty? && @modes == @own[:modes]
            REAL[:result].bind_call(Coverage, stop: false, clear: true)
          else
            fold(REAL[:result].bind_call(Coverage, stop: false, clear: true))
            taken = @own[:acc]
            @own[:acc] = {}
            taken
          end
        end
      end

      def setup(args)
        raise ArgumentError, "wrong number of arguments (given #{args.size}, expected 0..1)" if args.size > 1

        modes = parse(args)
        locked do
          raise "coverage measurement is already setup" if @user

          wanted = wanted(modes)
          read = if wanted == @modes
                   REAL[:result].bind_call(Coverage, stop: false, clear: true)
                 else
                   restart(wanted)
                 end
          fold(read)
          @user = { modes: modes, acc: {}, seen: {}, running: false, before: read.keys.to_h { |path| [path, true] } }
        end
        nil
      end

      def resume
        locked do
          raise "coverage measurement is not set up yet" if @user.nil?
          raise "coverage measurement is already running" if @user[:running]

          # What ran while it was suspended is not the program's.
          fold(REAL[:result].bind_call(Coverage, stop: false, clear: true))
          @user[:running] = true
        end
        nil
      end

      def suspend
        locked do
          raise "coverage measurement is not running" unless @user && @user[:running]

          fold(REAL[:result].bind_call(Coverage, stop: false, clear: true))
          @user[:running] = false
        end
        nil
      end

      # Whether the program has set up Coverage of its own.
      def program? = !@user.nil?

      def state
        return :idle if @user.nil?

        @user[:running] ? :running : :suspended
      end

      def result(stop, clear)
        locked do
          raise "coverage measurement is not enabled" if @user.nil?

          fold(REAL[:result].bind_call(Coverage, stop: false, clear: true))
          view = @user[:acc]
          shown = view.transform_values { |data| @user[:modes] == :compatible ? data[:lines] : data.dup }
          @user[:acc] = {} if clear
          @user = nil if stop
          shown
        end
      end

      private

      def locked(&block)
        @lock.owned? ? yield : @lock.synchronize(&block)
      rescue ThreadError
        # A signal handler may not take a lock; it runs between the main
        # thread's statements, so it reads alone.
        yield
      end

      # The modes Ruby's `Coverage.setup` reads from its argument.
      def parse(args)
        return :compatible if args.empty?

        option = args[0]
        return { lines: true, branches: true, methods: true, eval: true } if option == :all

        unless option.respond_to?(:to_hash)
          name = { nil => "nil", true => "true", false => "false" }.fetch(option) { option.class }
          raise TypeError, "no implicit conversion of #{name} into Hash"
        end
        option = option.to_hash
        modes = MODES.select { |mode| option[mode] }.to_h { |mode| [mode, true] }
        raise "cannot enable lines and oneshot_lines simultaneously" if modes[:lines] && modes[:oneshot_lines]

        modes.empty? ? :compatible : modes
      end

      # The real Coverage's modes once it serves the program's too: lines
      # count every execution, so they stand in for one-shot lines.
      def wanted(modes)
        modes = { lines: true } if modes == :compatible
        wanted = @modes.merge(modes.slice(:branches, :methods, :eval))
        if modes[:lines] || @modes[:lines]
          wanted.delete(:oneshot_lines)
          wanted[:lines] = true
        elsif modes[:oneshot_lines]
          wanted[:oneshot_lines] = true
        end
        wanted
      end

      # Ruby sets a mode only as Coverage starts, and measures only the
      # files compiled after: what ran so far goes to each view first.
      def restart(wanted)
        fold(REAL[:result].bind_call(Coverage, stop: true, clear: true))
        REAL[:setup].bind_call(Coverage, wanted)
        REAL[:resume].bind_call(Coverage)
        @modes = wanted
        on_restart&.call(wanted.keys - @own[:modes].keys)
        {}
      end

      def fold(read)
        give(@own, read)
        give(@user, read) if @user && @user[:running]
      end

      def give(view, read)
        modes = view[:modes] == :compatible ? { lines: true } : view[:modes]
        acc = view[:acc]
        before = view[:before]
        read.each do |path, data|
          next if before&.key?(path)

          shown = {}
          if modes[:lines]
            shown[:lines] = data[:lines]
          elsif modes[:oneshot_lines]
            shown[:oneshot_lines] = data[:oneshot_lines] || first_runs(data[:lines], view[:seen][path] ||= {})
          end
          shown[:branches] = data[:branches] if modes[:branches]
          shown[:methods] = data[:methods] if modes[:methods]
          held = acc[path]
          acc[path] = held ? add(held, shown) : shown
        end
      end

      # One-shot lines from line counts: each line once, the first time.
      def first_runs(counts, seen)
        (counts || []).each_with_index.filter_map do |count, index|
          next if count.nil? || count.zero? || seen.key?(index)

          seen[index] = true
          index + 1
        end
      end

      def add(held, more)
        held.merge(more) do |mode, a, b|
          case mode
          when :lines
            Array.new([a.size, b.size].max) { |i| a[i].nil? && b[i].nil? ? nil : a[i].to_i + b[i].to_i }
          when :oneshot_lines then a | b
          when :methods then a.merge(b) { |_, x, y| x + y }
          else a.merge(b) { |_, x, y| x.merge(y) { |_, p, q| p + q } }
          end
        end
      end
    end

    # What the program calls: Ruby's own Coverage API, on its view.
    module Facade
      def setup(*args) = SharedCoverage.setup(args)

      def start(*args)
        SharedCoverage.setup(args)
        SharedCoverage.resume
      end

      def resume = SharedCoverage.resume
      def suspend = SharedCoverage.suspend
      def state = SharedCoverage.state
      def running? = SharedCoverage.state == :running

      def result(stop: true, clear: true)
        if stop && !clear
          warn("stop implies clear", uplevel: 1)
          clear = true
        end
        SharedCoverage.result(stop, clear)
      end

      def peek_result = SharedCoverage.result(false, false)
    end
  end

  # Child processes and threads inherit the current phase identity.
  module Propagation
    def self.install(runtime)
      Process.singleton_class.prepend(Module.new do
        define_method(:spawn) do |*args, **kwargs, &block|
          args = Supercov::Propagation.with_environment(runtime, args)
          super(*args, **kwargs, &block)
        end
      end)
      Kernel.singleton_class.prepend(Module.new do
        define_method(:spawn) do |*args, **kwargs, &block|
          args = Supercov::Propagation.with_environment(runtime, args)
          super(*args, **kwargs, &block)
        end
        define_method(:system) do |*args, **kwargs, &block|
          args = Supercov::Propagation.with_environment(runtime, args)
          super(*args, **kwargs, &block)
        end
      end)
      Kernel.prepend(Module.new do
        define_method(:spawn) do |*args, **kwargs, &block|
          args = Supercov::Propagation.with_environment(runtime, args)
          super(*args, **kwargs, &block)
        end
        define_method(:system) do |*args, **kwargs, &block|
          args = Supercov::Propagation.with_environment(runtime, args)
          super(*args, **kwargs, &block)
        end
        # Private, as Kernel's own are: a public `system` would answer it
        # sent to any object.
        private :spawn, :system
      end)
      IO.singleton_class.prepend(Module.new do
        define_method(:popen) do |*args, **kwargs, &block|
          args = Supercov::Propagation.with_environment(runtime, args)
          super(*args, **kwargs, &block)
        end
      end)
      # `exec` replaces this process with another program: no `at_exit`
      # runs, and what this one recorded would go with it. Close the
      # evidence first, as exit would; the new program keeps the identity.
      # (Should `exec` fail and the program go on, the rest of it is not
      # measured.)
      [Kernel, Kernel.singleton_class, Process.singleton_class].each do |owner|
        owner.prepend(Module.new do
          define_method(:exec) do |*args, **kwargs|
            args = Supercov::Propagation.with_environment(runtime, args)
            runtime.close
            super(*args, **kwargs)
          end
          # Kernel#exec is private: a public one would answer `exec` sent to
          # any object, a delegator's database connection's included.
          private :exec if owner == Kernel
        end)
      end
      # `exit!` runs no `at_exit` either.
      [Kernel, Kernel.singleton_class, Process.singleton_class].each do |owner|
        owner.prepend(Module.new do
          define_method(:exit!) do |*args|
            begin
              runtime.close
            rescue ThreadError
              # Called from a signal handler, which may take no lock.
            end
            super(*args)
          end
          private :exit! if owner == Kernel
        end)
      end
    end

    def self.with_environment(runtime, args)
      additions = runtime.child_environment
      return args if additions.empty?

      if args.first.is_a?(Hash)
        [args.first.merge(additions), *args[1..]]
      else
        [additions, *args]
      end
    end
  end

  @runtime = nil

  # Closes the evidence at exit, or once test-unit has run its tests where
  # they are still to run. A suite that required test-unit before this
  # runtime loaded (`ruby -rhelper`, as Rake's test task runs Ruby's own
  # gems: a command line's `-r` loads before RUBYOPT's) has its autorun
  # `at_exit` registered first, so Ruby calls it after this one: closed
  # here, every test after it wrote to a closed file.
  module CloseAfterAutoRun
    def run(...)
      super
    ensure
      Supercov.runtime&.close
    end
  end

  def self.close_after_tests(runtime)
    auto = defined?(::Test::Unit::AutoRunner) && ::Test::Unit::AutoRunner
    if auto && auto.respond_to?(:need_auto_run?) && auto.need_auto_run? && $!.nil?
      auto.singleton_class.prepend(CloseAfterAutoRun)
    else
      runtime.close
    end
  end

  def self.runtime
    @runtime
  end

  # Waits, in a process Supercov started while it was still reading the
  # project (`early_start.rs`), until the plan is there.
  def self.wait_for_the_plan
    gate = ENV.delete("SUPERCOV_GATE") or return
    told = IO.open(gate.to_i, "rb") { |file| file.read(1) }
    # The run ended before its command was to start.
    exit!(1) unless told
  end

  def self.install
    return @runtime if @runtime

    plan_path = ENV[PLAN_ENV]
    evidence_dir = ENV[EVIDENCE_DIR_ENV]
    run_id = ENV[RUN_ID_ENV]
    return nil if plan_path.to_s.empty? || evidence_dir.to_s.empty? || run_id.to_s.empty?

    wait_for_the_plan
    worker = ENV[WORKER_ENV].to_s
    if worker.empty?
      number = ENV["TEST_ENV_NUMBER"].to_s
      worker = number.empty? ? "main" : "worker-#{number}"
    end
    SharedCoverage.install({ oneshot_lines: true })
    runtime = Runtime.new(plan_path, evidence_dir, run_id, worker)
    $__supercov = Probe.new(runtime)
    SharedCoverage.on_restart = lambda do |added|
      next unless runtime.coverage_alone?

      runtime.limitation(
        "ruby-coverage-restarted",
        "the program started Ruby's Coverage with #{added.join(", ")}, which Ruby adds only by restarting it; " \
        "files measured through Coverage alone, without probes, are not measured after that",
      )
    end
    Ractor.singleton_class.prepend(RactorSafe::Started) if runtime.plan["ractors"]
    Loader.install
    @runtime = runtime
    inherited = ENV[CONTEXT_ENV]
    if inherited && !inherited.empty?
      begin
        identity = Requests.inherited(inherited)
        if identity
          runtime.switch(worker: identity["worker"], test: identity["test"], retry: identity["retry"], phase: identity["phase"])
          runtime.inherited_identity = runtime.current_identity
        end
      rescue ArgumentError, TypeError, KeyError
        runtime.limitation("ruby-inherited-context-invalid", "SUPERCOV_CONTEXT was not a valid Supercov identity")
      end
    end
    Attach.install(runtime)
    Propagation.install(runtime)
    Requests.install(runtime)
    at_exit { close_after_tests(runtime) }
    runtime
  rescue StandardError => error
    warn("[supercov] Ruby runtime disabled: #{error.class}: #{error.message}")
    nil
  end
end

Supercov.install
