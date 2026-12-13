import { describe, expect, it } from "vitest";

import type { RegistryIndex } from "./core";
import { finishSetup, missing, offers, setupPending } from "./setup";

describe("first-run setup", () => {
  it("runs on a first start only", () => {
    const stored = new Map<string, string>();
    const storage = { getItem: (k: string) => stored.get(k) ?? null, setItem: (k: string, v: string) => void stored.set(k, v) };
    expect(setupPending(storage, 0)).toBe(true);
    expect(setupPending(storage, 1)).toBe(false);
    finishSetup(storage);
    expect(setupPending(storage, 0)).toBe(false);
  });

  it("offers the recommended add-ons not installed yet, at their newest version", () => {
    const release = (version: string) => ({ version, permissions: [], network: [], verified: false });
    const listing = (id: string, recommended: boolean, versions = [release("1.0.0")]) =>
      ({ id, name: id, description: "", key: "", source: "", recommended, versions });
    const index: RegistryIndex = {
      addons: [
        listing("dockpost.calendar", true, [release("1.2.0"), release("1.10.0"), release("1.9.0")]),
        listing("dockpost.tasks", true),
        listing("dockpost.empty", true, []),
        listing("org.example.notes", false),
      ],
    };
    const offered = offers(index, [{ id: "dockpost.tasks" }]);
    expect(offered.map((o) => [o.listing.id, o.release.version])).toEqual([["dockpost.calendar", "1.10.0"]]);
  });

  it("notices a missing provider and a missing mail view", () => {
    expect(missing([])).toEqual({ provider: true, mailView: true });
    const jmap = { provides: ["mail.store"], signsIn: true };
    const mail = { provides: ["mail.view"], signsIn: false };
    expect(missing([jmap])).toEqual({ provider: false, mailView: true });
    expect(missing([jmap, mail])).toEqual({ provider: false, mailView: false });
  });
});
