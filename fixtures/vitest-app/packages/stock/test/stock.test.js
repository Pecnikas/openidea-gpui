import { describe, expect, it } from "vitest";
import { Stock } from "../src/stock.js";

describe("Stock", () => {
  it("receives goods", () => {
    expect(new Stock().receive("bolt", 5).level("bolt")).toBe(5);
  });

  describe("shipping", () => {
    it("ships what is there", () => {
      expect(new Stock().receive("nut", 3).ship("nut", 2).level("nut")).toBe(1);
    });

    it("refuses to ship more than there is", () => {
      expect(() => new Stock().ship("nut", 1)).toThrow("not enough nut");
    });

    // FIXME: opt-in failure for the test tree (OPENIDEA_FAIL=1).
    it("fails on request", () => {
      expect(new Stock().receive("bolt", 1).level("bolt")).toBe(process.env.OPENIDEA_FAIL ? 2 : 1);
    });
  });
});
