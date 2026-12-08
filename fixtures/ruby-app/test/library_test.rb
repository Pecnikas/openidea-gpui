# frozen_string_literal: true

require_relative "test_helper"

class LibraryTest < Minitest::Test
  def setup
    @library = Shelf::Library.new
    @library.add("Dune", "Frank Herbert", 1965)
    @library.add("Piranesi", "Susanna Clarke", 2020)
  end

  def test_by_author
    assert_equal ["Dune"], @library.by_author("Frank Herbert").map(&:title)
  end

  def test_classics
    assert_equal ["Dune"], @library.classics.map(&:title)
  end

  def test_empty_title_is_refused
    assert_raises(ArgumentError) { @library.add("  ", "Nobody", 2000) }
  end

  def test_opt_in_failure
    skip "set OPENIDEA_FAIL=1 to see a failure" unless ENV["OPENIDEA_FAIL"]
    assert_equal 3, @library.count
  end
end
