import type { Mailbox } from "@dockpost/sdk";
import { describe, expect, it } from "vitest";

import { NO_SETTINGS, arrange, iconOf, moveBefore, siblings, tree } from "./folders";

const folder = (id: string, sortOrder: number, role: Mailbox["role"] = null, parent: string | null = null): Mailbox => ({
  id,
  name: id,
  parent,
  role,
  sortOrder,
  total: 0,
  unread: 0,
});

const folders = [folder("trash", 9, "trash"), folder("inbox", 1, "inbox"), folder("work", 5)];
const ids = (list: Mailbox[]) => list.map((f) => f.id);

describe("folder arrangement", () => {
  it("follows the server's order until the user names one", () => {
    expect(ids(arrange(folders, NO_SETTINGS))).toEqual(["inbox", "work", "trash"]);
  });

  it("puts the user's order first and new folders after it", () => {
    const settings = { ...NO_SETTINGS, order: ["work", "inbox"] };
    expect(ids(arrange(folders, settings))).toEqual(["work", "inbox", "trash"]);
  });

  it("moves a folder before another or to the end", () => {
    expect(moveBefore(["a", "b", "c"], "c", "a")).toEqual(["c", "a", "b"]);
    expect(moveBefore(["a", "b", "c"], "a", null)).toEqual(["b", "c", "a"]);
  });

  it("gives system folders an icon by role unless the user chose one", () => {
    expect(iconOf(folders[0]!, NO_SETTINGS)).toBe("trash");
    expect(iconOf(folders[2]!, NO_SETTINGS)).toBe("folder");
    expect(iconOf(folders[2]!, { ...NO_SETTINGS, icons: { work: "briefcase" } })).toBe("briefcase");
  });

  const nested = [
    folder("inbox", 1, "inbox"),
    folder("receipts", 2, null, "inbox"),
    folder("2026", 1, null, "receipts"),
    folder("work", 5),
    folder("lost", 6, null, "gone"),
  ];
  const placed = (list: ReturnType<typeof tree>) => list.map((p) => `${p.depth}:${p.folder.id}`);

  const open = { ...NO_SETTINGS, expanded: ["inbox", "receipts"] };

  it("nests subfolders under their parent", () => {
    expect(placed(tree(nested, open))).toEqual(["0:inbox", "1:receipts", "2:2026", "0:work", "0:lost"]);
  });

  it("starts collapsed, but always shows the open folder", () => {
    expect(placed(tree(nested, NO_SETTINGS))).toEqual(["0:inbox", "0:work", "0:lost"]);
    expect(placed(tree(nested, NO_SETTINGS, false, "2026"))).toEqual(["0:inbox", "1:receipts", "2:2026", "0:work", "0:lost"]);
    const [inbox] = tree(nested, NO_SETTINGS);
    expect([inbox!.parent, inbox!.expanded]).toEqual([true, false]);
  });

  it("hides a hidden folder's subfolders with it, unless editing", () => {
    const settings = { ...NO_SETTINGS, hidden: ["receipts"] };
    expect(placed(tree(nested, { ...settings, expanded: ["inbox"] }))).toEqual(["0:inbox", "0:work", "0:lost"]);
    const editing = tree(nested, settings, true);
    expect(editing).toHaveLength(5);
    // While editing, its subfolders show as hidden too, through it.
    expect(editing.filter((p) => p.hidden).map((p) => [p.folder.id, p.hiddenByParent])).toEqual([
      ["receipts", false],
      ["2026", true],
    ]);
  });

  it("lists a folder's siblings", () => {
    expect(siblings(nested, NO_SETTINGS, nested[3]!)).toEqual(["inbox", "work"]);
    expect(siblings(nested, NO_SETTINGS, nested[2]!)).toEqual(["2026"]);
  });
});
