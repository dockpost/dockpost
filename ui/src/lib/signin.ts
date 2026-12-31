import type { AccountView } from "./core";

type Storage = Pick<globalThis.Storage, "getItem" | "setItem">;

const HIDDEN = "dockpost.signInHidden";
const entry = (account: string, contract: string) => `${account}/${contract}`;

function hidden(storage: Storage): string[] {
  try {
    const kept: unknown = JSON.parse(storage.getItem(HIDDEN) ?? "[]");
    return Array.isArray(kept) ? kept : [];
  } catch {
    return [];
  }
}

/** What a view is for: `contacts.view` shows what `contacts.store` holds. */
export const contractOf = (slot: string | null) => slot?.replace(/\.view$/, ".store") ?? "";

/** The accounts that would fill a view once the user signs in again, but for those the user hid. */
export function lacking(slot: string | null, accounts: AccountView[], storage: Storage): AccountView[] {
  const contract = contractOf(slot);
  const kept = hidden(storage);
  return accounts.filter((a) => a.signInFor.includes(contract) && !kept.includes(entry(a.id, contract)));
}

export const hide = (slot: string | null, account: string, storage: Storage) =>
  storage.setItem(HIDDEN, JSON.stringify([...hidden(storage), entry(account, contractOf(slot))]));
