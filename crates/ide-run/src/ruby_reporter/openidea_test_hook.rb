# Written by OpenIDEA for test runs. Loaded first in every Ruby the run starts
# (RUBYLIB=<this directory>, RUBYOPT=-ropenidea_test_hook).
#
# Registers the test reporter once a test framework is loaded. Minitest 5 would find a plugin on
# its own, Minitest 6 does not load plugins any more, so both are registered the same way. RSpec
# gets a listener on its reporter, added when the suite starts (after its formatters are set up).
if ENV["OPENIDEA_TEST_REPORT"]
  module OpenIdeaTestHook
    @registered = false
    @rspec = false

    def self.register
      register_rspec
      return if @registered
      return unless defined?(::Minitest) && ::Minitest.respond_to?(:extensions) && defined?(::Minitest::AbstractReporter)

      @registered = true
      require "openidea/minitest_reporter"
      ::Minitest.extensions << "openidea" unless ::Minitest.extensions.include?("openidea")
    rescue StandardError, LoadError
      nil # reporting must never break a test run
    end

    def self.register_rspec
      return if @rspec
      return unless defined?(::RSpec::Core::Reporter) && ::RSpec.respond_to?(:configure)

      @rspec = true
      require "openidea/rspec_reporter"
      ::RSpec.configure { |c| c.before(:suite) { OpenIdea::RSpecListener.attach(c.reporter) } }
    rescue StandardError, LoadError
      nil
    end

    # `require "minitest/autorun"` loads Minitest through require_relative, so look after every require.
    module Watch
      def require(path)
        result = super
        OpenIdeaTestHook.register
        result
      end
    end
  end

  Kernel.prepend(OpenIdeaTestHook::Watch)
end
