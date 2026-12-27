import { describe, expect, it } from "vitest";

import type { InstalledAddon, RegistryIndex } from "./core";
import { iconUrl, matching, storeItems } from "./store";

const release = (version: string) => ({ version, permissions: [], network: [], verified: false });
const listing = (id: string, versions: string[], description = "") =>
  ({ id, name: id, description, key: "", source: "", recommended: false, versions: versions.map(release) });
const installed = (id: string, version: string): InstalledAddon =>
  ({ id, version, title: id, revoked: false, provides: [], permissions: [], network: [], actions: [], signsIn: false, key: null });

describe("the store", () => {
  const registry: RegistryIndex = {
    addons: [listing("mail", ["1.0.0", "1.2.0"], "Folders and messages"), listing("tasks", ["1.0.0"]), listing("later", [])],
  };

  it("shows every add-on once, with its update", () => {
    const items = storeItems([installed("own", "3.0.0"), installed("mail", "1.0.0"), installed("tasks", "1.0.0")], registry);
    expect(items.map((i) => [i.id, i.installed?.version, i.release?.version, i.update])).toEqual([
      ["mail", "1.0.0", "1.2.0", true],
      ["tasks", "1.0.0", "1.0.0", false],
      ["later", undefined, undefined, false],
      ["own", "3.0.0", undefined, false],
    ]);
  });

  it("shows what is installed without the registry", () => {
    expect(storeItems([installed("mail", "1.0.0")], null).map((i) => i.id)).toEqual(["mail"]);
  });

  it("finds add-ons by every word", () => {
    const items = storeItems([], registry);
    expect(matching(items, " mail FOLD ").map((i) => i.id)).toEqual(["mail"]);
    expect(matching(items, "mail tasks")).toEqual([]);
    expect(matching(items, "")).toHaveLength(3);
  });

  it("takes only icons it can encode", () => {
    expect(iconUrl("<svg></svg>")).toBe("data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=");
    expect(iconUrl("<svg>ü</svg>")).toBeNull();
    expect(iconUrl(null)).toBeNull();
  });
});
