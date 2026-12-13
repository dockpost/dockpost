import { describe, expect, it } from "vitest";

import { outside } from "./dismiss";

describe("outside", () => {
  const box = { left: 10, right: 110, top: 20, bottom: 70 } as DOMRect;
  it("tells the backdrop from the dialog", () => {
    expect(outside(5, 30, box)).toBe(true);
    expect(outside(50, 80, box)).toBe(true);
    expect(outside(50, 30, box)).toBe(false);
    expect(outside(110, 70, box)).toBe(false);
  });
});
