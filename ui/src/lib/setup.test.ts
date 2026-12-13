import { describe, expect, it } from "vitest";

import { finishSetup, setupPending } from "./setup";

describe("first-run setup", () => {
  it("runs on a first start only", () => {
    const stored = new Map<string, string>();
    const storage = { getItem: (k: string) => stored.get(k) ?? null, setItem: (k: string, v: string) => void stored.set(k, v) };
    expect(setupPending(storage, 0)).toBe(true);
    expect(setupPending(storage, 1)).toBe(false);
    finishSetup(storage);
    expect(setupPending(storage, 0)).toBe(false);
  });
});
