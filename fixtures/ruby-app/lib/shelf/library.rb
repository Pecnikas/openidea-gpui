# frozen_string_literal: true

module Shelf
  # The books, kept in the order they were added.
  class Library
    include Enumerable

    def initialize
      @books = []
    end

    def add(title, author, year)
      raise ArgumentError, "title must not be empty" if title.strip.empty?

      book = Book.new(title, author, year)
      @books << book
      book
    end

    def each(&)
      @books.each(&)
    end

    def by_author(author)
      select { |book| book.author == author }
    end

    # TODO: lend books out
    def classics(today = 2026)
      unused = @books.size
      select { |book| book.classic?(today) }
    end
  end
end
