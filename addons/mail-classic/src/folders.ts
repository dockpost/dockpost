import type { Mailbox } from "@dockpost/sdk";

import type { IconName } from "./icons";

/** How the user arranged one account's folders. Kept in the add-on's storage. */
export interface FolderSettings {
  order: string[];
  hidden: string[];
  icons: Record<string, IconName>;
}

export const NO_SETTINGS: FolderSettings = { order: [], hidden: [], icons: {} };

export const settingsKey = (account: string) => `folders:${account}`;

const ROLE_ICONS: Record<NonNullable<Mailbox["role"]>, IconName> = {
  inbox: "inbox",
  archive: "archive",
  drafts: "pencil",
  sent: "send",
  junk: "ban",
  trash: "trash",
};

export const iconOf = (folder: Mailbox, settings: FolderSettings): IconName =>
  settings.icons[folder.id] ?? (folder.role ? ROLE_ICONS[folder.role] : "folder");

/** The folders in the user's order; folders it does not name yet follow in the server's order. */
export function arrange(folders: readonly Mailbox[], settings: FolderSettings): Mailbox[] {
  const server = [...folders].sort((a, b) => a.sortOrder - b.sortOrder || a.name.localeCompare(b.name));
  const position = (folder: Mailbox) => {
    const mine = settings.order.indexOf(folder.id);
    return mine === -1 ? settings.order.length + server.indexOf(folder) : mine;
  };
  return server.sort((a, b) => position(a) - position(b));
}

/** `order` with `id` moved to where `before` is, or to the end. */
export function moveBefore(order: readonly string[], id: string, before: string | null): string[] {
  const rest = order.filter((o) => o !== id);
  const at = before === null ? -1 : rest.indexOf(before);
  return at === -1 ? [...rest, id] : [...rest.slice(0, at), id, ...rest.slice(at)];
}

export interface Placed {
  folder: Mailbox;
  /** How many parents it has, for the indent. */
  depth: number;
}

/**
 * The folders as a tree in the user's order: each folder followed by its subfolders.
 * Hidden folders take their subfolders with them unless `withHidden`. A folder whose
 * parent is not listed counts as a top-level one.
 */
export function tree(folders: readonly Mailbox[], settings: FolderSettings, withHidden = false): Placed[] {
  const ordered = arrange(folders, settings);
  const ids = new Set(ordered.map((f) => f.id));
  const parentOf = (f: Mailbox) => (f.parent && ids.has(f.parent) ? f.parent : null);
  const placed: Placed[] = [];
  const visit = (parent: string | null, depth: number) => {
    for (const folder of ordered) {
      if (parentOf(folder) !== parent || (!withHidden && settings.hidden.includes(folder.id))) continue;
      placed.push({ folder, depth });
      visit(folder.id, depth + 1);
    }
  };
  visit(null, 0);
  return placed;
}

/** The folders that share `folder`'s parent, in the user's order, as IDs. */
export const siblings = (folders: readonly Mailbox[], settings: FolderSettings, folder: Mailbox): string[] =>
  arrange(folders, settings)
    .filter((f) => (f.parent ?? null) === (folder.parent ?? null))
    .map((f) => f.id);
