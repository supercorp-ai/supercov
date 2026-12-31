# frozen_string_literal: true

# Supercov RSpec adapter: exact example, retry and before/example/after phase
# identity plus RSpec's own outcome, recorded without changing how examples run.

module Supercov
  module RSpecAdapter
    RUNNER = "rspec"

    module ExampleHooks
      def with_around_and_singleton_context_hooks(*args, &block)
        Supercov::RSpecAdapter.enter(self, "setup")
        super
      end

      def run_before_example
        result = super
        Supercov::RSpecAdapter.enter(self, "call")
        result
      end

      def run_after_example
        Supercov::RSpecAdapter.enter(self, "teardown")
        super
      end

      # The hooks here run around every example, so each failure listed
      # `# ./.supercov/…/supercov_rspec.rb:13:in '…with_around_and_singleton_context_hooks'`
      # under the spec's own line. RSpec leaves frames out by pattern, but
      # never one under the working directory, which is where these lie; they
      # are taken out of the exception before RSpec keeps it.
      def set_exception(exception)
        Supercov::RSpecAdapter.note_exception(self)
        Supercov::RSpecAdapter.without_own_frames(exception)
        super
      end

      def finish(reporter)
        result = super
        Supercov::RSpecAdapter.finish(self)
        result
      end
    end

    @runtime = nil
    @state = {}

    def self.install(runtime)
      return if @runtime

      @runtime = runtime
      runtime.adapter_active = true
      ::RSpec::Core::Example.prepend(ExampleHooks)
    end

    def self.without_own_frames(exception)
      @runtime.without_own_frames(exception)
      return unless exception.respond_to?(:all_exceptions)

      exception.all_exceptions.each { |failure| @runtime.without_own_frames(failure) }
    rescue StandardError
      nil
    end

    def self.identity(example)
      id = example.id.to_s.sub(%r{\A\./}, "")
      retry_index = example.metadata[:retry_attempts].to_i
      { worker: @runtime.worker, test: id, retry: retry_index, phase: nil }
    end

    # RSpec's own switches say how to run an example, not what it is.
    RUN_KEYS = %i[skip pending focus aggregate_failures].freeze

    # The example's tags: metadata set to true (`it "pays", :api`), with its
    # group's, and its `type` (`type: :request`), as `--tag` selects them.
    def self.tags(example)
      metadata = example.metadata
      tags = []
      metadata.each do |key, value|
        tags << key.to_s if value == true && key.is_a?(Symbol) && !RUN_KEYS.include?(key)
      end
      type = metadata[:type]
      tags << type.to_s if type.is_a?(Symbol) || type.is_a?(String)
      tags.uniq
    rescue StandardError
      []
    end

    # RSpec's identity is "spec/m_spec.rb[1:1]" -- a path with a scope suffix,
    # not a path. Metadata carries the file itself.
    def self.source_file(example)
      metadata = example.metadata
      metadata[:absolute_file_path] || metadata[:file_path]
    end

    def self.enter(example, phase)
      state = (@state[example] ||= { failed: {} })
      state[:phase] = phase
      identity = identity(example)
      identity[:phase] = phase
      @runtime.switch(identity)
    end

    def self.note_exception(example)
      state = @state[example]
      return unless state

      state[:failed][state[:phase]] = true if state[:phase]
    end

    def self.finish(example)
      state = @state.delete(example)
      result = example.execution_result
      phases = if state
        ran_phases(state, result)
      elsif ::RSpec.configuration.dry_run?
        return
      elsif result.status == :pending
        # A declaration without a body, xit or a skipped context goes
        # straight to finish. No setup or teardown ran for this example.
        [["call", "skipped", false]]
      elsif result.status == :failed
        # A failing before(:context) blocks every example in the group.
        [["setup", "failed", false]]
      else
        return
      end

      identity = identity(example)
      title = example.full_description rescue nil
      @runtime.outcome(identity[:worker], identity[:test], identity[:retry], phases, RUNNER, source_file(example), tags(example), title)
      @runtime.switch(nil) if state
    end

    def self.ran_phases(state, result)
      # A pending example that fails keeps its exception separately.
      # If the assertion succeeds, RSpec raises to flag the unexpected pass.
      fixed = result.pending_fixed? && result.exception.is_a?(::RSpec::Core::Pending::PendingExampleFixedError)
      xfail = fixed || (result.status == :pending && !result.pending_exception.nil?)
      call_outcome =
        case result.status
        when :passed then "passed"
        when :pending then "skipped"
        else "failed"
        end
      %w[setup call teardown].map do |phase|
        outcome = if fixed && phase == "call"
          "passed"
        elsif state[:failed][phase]
          "failed"
        elsif phase == "call"
          call_outcome
        else
          "passed"
        end
        [phase, outcome, xfail]
      end
    end
  end
end
