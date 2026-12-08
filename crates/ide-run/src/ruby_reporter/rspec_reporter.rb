# Written by OpenIDEA for test runs; registered by `openidea_test_hook.rb` once RSpec is loaded.
# Nothing in the project is changed, and RSpec's own formatters still print.
#
# The records of the Minitest reporter, one per line on stdout, with the path of example groups in "p":
#   @@OPENIDEA@@{"t":"group","p":["Shelf::Book","#classic?"],"f":"/abs/spec/book_spec.rb","l":12}
#   @@OPENIDEA@@{"t":"start","p":["Shelf::Book","#classic?","is true"],"f":"/abs/spec/book_spec.rb","l":13}
#   @@OPENIDEA@@{"t":"result","p":[...],"s":"failed","d":0.001,"f":...,"l":...,"m":"text","af":...,"al":...}
#   @@OPENIDEA@@{"t":"summary","runs":4,"passed":2,"failures":1,"errors":0,"skips":1,"d":0.4}
require "json"

module OpenIdea
  class RSpecListener
    MARK = "@@OPENIDEA@@"
    EVENTS = %i[example_group_started example_started example_passed example_failed example_pending dump_summary].freeze

    def self.attach(reporter)
      reporter.register_listener(new($stdout), *EVENTS)
    end

    def initialize(io)
      @io = io
      @lock = Mutex.new
    end

    def example_group_started(notification)
      group = notification.group
      emit(t: "group", p: groups(group), **where(group.metadata))
    end

    def example_started(notification)
      example = notification.example
      # An example without a description gets one when it has run: its result names it.
      return if example.metadata[:description].to_s.empty?

      emit(t: "start", p: path(example), **where(example.metadata))
    end

    def example_passed(notification)
      result(notification.example, "passed", "")
    end

    def example_failed(notification)
      example = notification.example
      error = example.execution_result.exception
      message = error ? failure_text(error) : ""
      result(example, "failed", message, **failed_at(error))
    end

    def example_pending(notification)
      example = notification.example
      result(example, "skipped", example.execution_result.pending_message.to_s)
    end

    def dump_summary(notification)
      runs = notification.example_count
      failures = notification.failure_count
      skips = notification.pending_count
      emit(t: "summary", runs: runs, passed: runs - failures - skips, failures: failures,
           errors: notification.errors_outside_of_examples_count, skips: skips, d: notification.duration)
    end

    private

    def result(example, status, message, **extra)
      emit(t: "result", p: path(example), s: status, d: example.execution_result.run_time, m: message,
           **where(example.metadata), **extra)
    end

    def groups(group)
      group.parent_groups.reverse.map { |g| g.description.to_s }
    end

    def path(example)
      groups(example.example_group) + [example.description.to_s]
    end

    def where(metadata)
      { f: metadata[:absolute_file_path] || File.expand_path(metadata[:file_path].to_s), l: metadata[:line_number] }
    end

    def failure_text(error)
      expectation = defined?(::RSpec::Expectations::ExpectationNotMetError) &&
                    error.is_a?(::RSpec::Expectations::ExpectationNotMetError)
      text = error.message.to_s.sub(/\A\n+/, "")
      expectation ? text : "#{error.class}: #{text}"
    end

    # The first frame of the project (outside gems and Ruby itself) where the example failed.
    def failed_at(error)
      return {} unless error

      lines = ::RSpec.configuration.backtrace_formatter.format_backtrace(error.backtrace || [])
      file, line = lines.lazy.map { |l| l.match(/\A(.+?):(\d+)(?::in |\z)/)&.captures }.find(&:itself)
      file ? { af: File.expand_path(file), al: line.to_i } : {}
    rescue StandardError
      {}
    end

    def emit(record)
      line = "#{MARK}#{JSON.generate(record)}\n"
      @lock.synchronize { @io.write(line) }
    rescue StandardError
      nil # reporting must never fail a test run
    end
  end
end
