import { describe, expect, it } from "vitest";

import { inOrder, loadOrder, moveBefore } from "./order";

const items = [{ id: "mail" }, { id: "calendar" }, { id: "tasks" }];
const ids = (list: { id: string }[]) => list.map((i) => i.id);

describe("rail order", () => {
  it("keeps the given order until the user saved one", () => {
    expect(ids(inOrder(items, []))).toEqual(["mail", "calendar", "tasks"]);
  });

  it("puts the saved order first and new views after it", () => {
    expect(ids(inOrder(items, ["tasks", "gone", "mail"]))).toEqual(["tasks", "mail", "calendar"]);
  });

  it("moves an entry before another or to the end", () => {
    expect(moveBefore(["a", "b", "c"], "c", "a")).toEqual(["c", "a", "b"]);
    expect(moveBefore(["a", "b", "c"], "a", null)).toEqual(["b", "c", "a"]);
  });

  it("reads a broken saved order as none", () => {
    expect(loadOrder({ getItem: () => "{" })).toEqual([]);
    expect(loadOrder({ getItem: () => '["a", 1]' })).toEqual(["a"]);
  });
});
