# frozen_string_literal: true

# Ruby compiles every file it loads again in every process: a third of what a
# short suite takes. What it compiled is kept from run to run, as Bootsnap
# does for a Rails app, and loaded where everything that decides it is the
# same: the file's text, compared whole, the probes put into it, its path,
# the Ruby and the options it compiles with.
#
# The measured program only loads what is kept, and notes what was not
# there. Once it has ended Supercov runs this file as a program of its own
# (`ruby --disable-gems supercov_kept.rb <store> <notes>...`), which compiles
# those for the next run: a process with Ruby's Coverage on, as every measured
# one is, may not write out what it compiles.
#
# A file Ruby warns about is never kept, so every run prints its warning, and
# one that does not compile is left to Ruby to refuse.
module Supercov
  class Kept
    # `notes` is the directory the run reads what to compile from.
    def initialize(directory, notes, crc32)
      @directory = directory
      @notes = notes
      @crc32 = crc32
      @missing = {}
      @pid = Process.pid
    end

    # The compiled file, or nil where the program is to compile it. `source`
    # is the file as it is, and `plan` its part of the probe plan, at
    # `offset` of the plan file (nil for a file Supercov puts nothing into).
    def load(path, source, plan = nil, offset = nil)
      return nil if ::RubyVM.keep_script_lines || defined?(::SCRIPT_LINES__)

      meta = Kept.meta(path, told)
      place = Kept.place(@directory, @crc32, meta)
      compiled = read(place, Kept.head(meta, source, plan))
      return compiled if compiled

      # A forked child notes what it met itself.
      unless @pid == Process.pid
        @pid = Process.pid
        @missing = {}
      end
      @missing[path] = [state, plan && [offset, plan.bytesize]]
      nil
    end

    # Says what was missing, for the program below to compile. `plan` is the
    # plan file.
    def close(plan)
      return if @missing.empty? || @pid != Process.pid

      name = "#{Process.pid}-#{Process.clock_gettime(Process::CLOCK_REALTIME, :nanosecond)}"
      # Written whole, then named so that it is read.
      part = File.join(@notes, "noting-#{name}")
      note = "#{RbConfig.ruby}\n".b << Marshal.dump([::RUBY_DESCRIPTION, plan, @missing])
      File.binwrite(part, note)
      File.rename(part, File.join(@notes, "compile-#{name}"))
    rescue StandardError
      nil
    end

    # What beside a file's text decides how Ruby compiles it, and whether it
    # says anything as it does.
    def state
      categories = ::Warning.respond_to?(:categories) ? ::Warning.categories : %i[deprecated experimental]
      [$VERBOSE, Encoding.default_external.name, categories.map { |category| [category, ::Warning[category]] },
       ::RubyVM::InstructionSequence.compile_option]
    end

    def self.told(state) = [::RUBY_DESCRIPTION, state].inspect

    def self.meta(path, told) = "#{path}\0#{told}".b

    def self.place(directory, crc32, meta) = File.join(directory, format("%08x", crc32.call(meta)))

    # All a kept file is compared by, before the checksum of its code and the
    # code, which starts on a boundary Ruby can read it from.
    def self.head(meta, source, plan)
      plan ||= ""
      head = [meta.bytesize, source.bytesize, plan.bytesize].pack("L<3") << meta << source.b << plan
      head << ("\0" * (-(head.bytesize + 4) % 16))
    end

    private

    # Written out once for as long as it stays the same.
    def told
      state = self.state
      return @told if @state == state

      @state = state
      @told = Kept.told(state)
    end

    def read(place, head)
      held = File.binread(place)
      return nil unless held.start_with?(head)

      code = held.byteslice(head.bytesize + 4, held.bytesize)
      return nil unless @crc32.call(code) == held.unpack1("L<", offset: head.bytesize)

      ::RubyVM::InstructionSequence.load_from_binary(code)
    rescue StandardError
      nil
    end
  end

  # The program that compiles what a run noted.
  module KeptCompiler
    @warned = false

    class << self
      attr_accessor :warned

      def run(directory, notes)
        require "zlib"
        ::Warning.define_singleton_method(:warn) { |*, **| KeptCompiler.warned = true }
        # A suite of many processes notes the same files in each: rack's 42
        # did, and compiling them for every note took 2.5 s.
        noted = notes.flat_map do |note|
          description, plan, missing = Marshal.load(File.binread(note).split("\n", 2).last) # rubocop:disable Security/MarshalLoad
          next [] unless description == ::RUBY_DESCRIPTION

          missing.map { |path, (state, part)| [path, state, plan, part] }
        end
        noted.uniq.each { |path, state, plan, part| keep(directory, path, state, plan, part) }
      end

      def keep(directory, path, state, plan, part)
        verbose, encoding, categories, options = state
        ::RubyVM::InstructionSequence.compile_option = options
        return unless ::RubyVM::InstructionSequence.compile_option == options

        ::Encoding.default_external = encoding
        categories.each { |category, on| ::Warning[category] = on }
        $VERBOSE = verbose
        source = File.binread(path)
        # Its probes and the plan's place are this run's: read as it read them.
        text = File.binread(plan, part[1], part[0]) if part
        self.warned = false
        compiled = text ? probed(path, source, text) : ::RubyVM::InstructionSequence.compile_file(path)
        return if warned || File.binread(path) != source

        meta = Kept.meta(path, Kept.told(state))
        write(Kept.place(directory, ::Zlib.method(:crc32), meta), Kept.head(meta, source, text), compiled.to_binary)
      rescue SyntaxError, StandardError
        # Ruby is to refuse it, or cannot write it out.
        nil
      end

      def probed(path, source, text)
        edits = Marshal.load(text)["edits"] # rubocop:disable Security/MarshalLoad
        ::RubyVM::InstructionSequence.compile(LoadTime.apply_edits(source, edits), path, path, 1)
      end

      # Written beside and moved: another run may be reading it.
      def write(place, head, code)
        part = "#{place}.#{Process.pid}"
        File.binwrite(part, head << [::Zlib.crc32(code)].pack("L<") << code)
        File.rename(part, place)
      end
    end
  end

  module LoadTime
    module_function

    # Sources are read as bytes; Ruby's default source encoding is UTF-8 and a
    # magic comment in the file still overrides it when compiling.
    # The result is UTF-8 whatever the bytes were read as, which is what Ruby
    # assumes for a file it compiles itself; a magic comment in the source
    # still wins. Returning the binary string for a file with no insertions
    # made its literals and regexps ASCII-8BIT under measurement.
    def apply_edits(source, edits)
      return source.dup.force_encoding(Encoding::UTF_8) if edits.empty?

      pieces = []
      cursor = 0
      edits.each_slice(2) do |offset, text|
        pieces << source.byteslice(cursor, offset - cursor)
        pieces << text.b
        cursor = offset
      end
      pieces << source.byteslice(cursor, source.bytesize - cursor)
      pieces.join.force_encoding(Encoding::UTF_8)
    end
  end
end

Supercov::KeptCompiler.run(ARGV[0], ARGV.drop(1)) if $PROGRAM_NAME == __FILE__
