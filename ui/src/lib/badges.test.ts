import { describe, expect, it } from "vitest";

import { badgeCount, badgeText, badgeTotal } from "./badges";

describe("badges", () => {
  it("accepts whole numbers and null, nothing else", () => {
    expect(badgeCount({ count: 3 })).toBe(3);
    expect(badgeCount({ count: null })).toBe(0);
    expect(() => badgeCount({ count: -1 })).toThrow();
    expect(() => badgeCount({ count: 1.5 })).toThrow();
    expect(() => badgeCount({ count: "3" })).toThrow();
  });

  it("caps the text and adds up the views", () => {
    expect(badgeText(7)).toBe("7");
    expect(badgeText(120)).toBe("99+");
    expect(badgeTotal({ mail: 4, chat: 2 })).toBe(6);
  });
});
