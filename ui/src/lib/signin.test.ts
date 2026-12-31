import { expect, it } from "vitest";

import { hide, lacking } from "./signin";

it("names the accounts a view lacks until the user hides them", () => {
  const stored = new Map<string, string>();
  const storage = { getItem: (k: string) => stored.get(k) ?? null, setItem: (k: string, v: string) => void stored.set(k, v) };
  const account = (id: string, signInFor: string[]) => ({ id, name: id, server: "", contracts: [], signInFor, soonerAfterSignIn: false });
  const accounts = [account("old", ["contacts.store"]), account("older", ["contacts.store", "tasks.store"]), account("new", [])];
  const ids = (slot: string | null) => lacking(slot, accounts, storage).map((a) => a.id);

  expect(ids("contacts.view")).toEqual(["old", "older"]);
  expect(ids("mail.view")).toEqual([]);
  expect(ids(null)).toEqual([]);
  hide("contacts.view", "older", storage);
  expect(ids("contacts.view")).toEqual(["old"]);
  expect(ids("tasks.view")).toEqual(["older"]);
  stored.set("dockpost.signInHidden", "broken");
  expect(ids("contacts.view")).toEqual(["old", "older"]);
});
