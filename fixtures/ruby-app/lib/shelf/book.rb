# frozen_string_literal: true

module Shelf
  # A book on the shelf.
  class Book
    attr_reader :title, :author, :year

    def initialize(title, author, year)
      @title = title.strip
      @author = author
      @year = year
    end

    def classic?(today = 2026)
      today - year >= 50
    end

    def to_s
      "#{title} by #{author} (#{year})"
    end
  end
end
