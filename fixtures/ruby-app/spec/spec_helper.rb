# frozen_string_literal: true

$LOAD_PATH.unshift File.expand_path("../lib", __dir__)
require "shelf"

RSpec.configure(&:disable_monkey_patching!)
