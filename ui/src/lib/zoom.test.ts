import { expect, it, vi } from "vitest";

vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
const { stepped } = await import("./zoom.svelte");

it("steps through the zoom levels, stops at both ends and goes back to normal", () => {
  expect(stepped(1, 1)).toBe(1.1);
  expect(stepped(1, -1)).toBe(0.9);
  expect(stepped(2, 1)).toBe(2);
  expect(stepped(0.8, -1)).toBe(0.8);
  expect(stepped(1.75, 0)).toBe(1);
});
