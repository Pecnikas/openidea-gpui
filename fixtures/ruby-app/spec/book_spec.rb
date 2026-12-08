# frozen_string_literal: true

require "spec_helper"

RSpec.describe Shelf::Book do
  subject(:book) { described_class.new("  Dune ", "Frank Herbert", 1965) }

  it "strips the title" do
    expect(book.title).to eq("Dune")
  end

  describe "#classic?" do
    it "is true after fifty years" do
      expect(book.classic?(2026)).to be(true)
    end

    it "is false for a new book" do
      expect(described_class.new("Piranesi", "Susanna Clarke", 2020).classic?(2026)).to be(false)
    end
  end

  context "when OPENIDEA_FAIL is set" do
    it "fails on purpose" do
      skip "set OPENIDEA_FAIL=1 to see a failure" unless ENV["OPENIDEA_FAIL"]
      expect(book.to_s).to eq("Dune")
    end
  end
end
