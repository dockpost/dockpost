import type { Mailbox } from "@dockpost/sdk";

import type { IconName } from "./icons";

/** How the user arranged one account's folders. Kept in the add-on's storage. */
export interface FolderSettings {
  order: string[];
  hidden: string[];
  icons: Record<string, IconName>;
  /** Folders whose subfolders show; all others start collapsed. */
  expanded: string[];
}

export const NO_SETTINGS: FolderSettings = { order: [], hidden: [], icons: {}, expanded: [] };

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
  /** It has subfolders, shown or not. */
  parent: boolean;
  /** Its subfolders show. */
  expanded: boolean;
  /** It is hidden, itself or through a parent. */
  hidden: boolean;
  /** A parent is hidden, which hides it whatever its own setting. */
  hiddenByParent: boolean;
}

/**
 * The folders as a tree in the user's order: each folder followed by its subfolders,
 * which show only when the folder is expanded or holds `open`. With `all`, as when
 * editing, hidden folders show too and every folder is expanded; otherwise hidden
 * folders take their subfolders with them. A folder whose parent is not listed counts
 * as a top-level one.
 */
export function tree(folders: readonly Mailbox[], settings: FolderSettings, all = false, open: string | null = null): Placed[] {
  const ordered = arrange(folders, settings);
  const ids = new Set(ordered.map((f) => f.id));
  const parentOf = (f: Mailbox) => (f.parent && ids.has(f.parent) ? f.parent : null);
  const parents = new Set(ordered.map(parentOf).filter((p) => p !== null));
  // The open folder's parents, so it never hides in a collapsed one.
  const byId = new Map(ordered.map((f) => [f.id, f]));
  const holding = new Set<string>();
  for (let at = byId.get(open ?? ""); at; ) {
    const up = parentOf(at);
    if (!up || holding.has(up)) break;
    holding.add(up);
    at = byId.get(up);
  }
  const placed: Placed[] = [];
  const visit = (parent: string | null, depth: number, hiddenByParent: boolean) => {
    for (const folder of ordered) {
      if (parentOf(folder) !== parent || (!all && settings.hidden.includes(folder.id))) continue;
      const expanded = all || settings.expanded.includes(folder.id) || holding.has(folder.id);
      const hidden = hiddenByParent || settings.hidden.includes(folder.id);
      placed.push({ folder, depth, parent: parents.has(folder.id), expanded, hidden, hiddenByParent });
      if (expanded) visit(folder.id, depth + 1, hidden);
    }
  };
  visit(null, 0, false);
  return placed;
}

/** The folders that share `folder`'s parent, in the user's order, as IDs. */
export const siblings = (folders: readonly Mailbox[], settings: FolderSettings, folder: Mailbox): string[] =>
  arrange(folders, settings)
    .filter((f) => (f.parent ?? null) === (folder.parent ?? null))
    .map((f) => f.id);
