import type { ShellMessage } from "@dockpost/sdk/protocol";

import type { AddonView } from "./addons";
import type { Command } from "./commands";
import type { AccountView, AvailableUpdate, RegistryIndex } from "./core";

/** An add-on's entry in the rail, the docking point for switching between add-ons. */
export interface RailEntry {
  id: string;
  title: string;
  icon: string | null;
}

export const shell = $state({
  views: [] as AddonView[],
  rail: [] as RailEntry[],
  active: null as string | null,
  commands: [] as Command[],
  paletteOpen: false,
  sheet: null as "accounts" | "settings" | "shortcuts" | null,
  accounts: [] as AccountView[],
  /** The account the accounts sheet signs in to again as it opens. */
  signIn: null as string | null,
  /** Whether the add-on store shows in place of the active view. */
  store: false,
  /** The add-on the store opens with. */
  storePick: null as string | null,
  /** The registry's index as last read. */
  registry: null as RegistryIndex | null,
  /** How many installed add-ons have a newer version. */
  addonUpdates: 0,
  /** The first-run setup's current step; null when it is not running. */
  setup: null as number | null,
  /** A newer release, once a check found one. */
  update: null as AvailableUpdate | null,
  notice: null as string | null,
  /** The numbers views show on their rail icons, by view. */
  badges: {} as Record<string, number>,
  /** Counts installs and uninstalls, so the views are listed again. */
  addonsChanged: 0,
  /** The view that handed something to the one in front, which offers the way back. */
  back: null as string | null,
  /** Counts the times a view was brought to the front, for it to take the focus. */
  shown: 0,
  /** Counts changes to the choices about notifications and the background. */
  desktopChanged: 0,
});

/** Brings a view to the front, over the store too, and lets it take the keys. */
export function show(view: string | null): void {
  shell.active = view;
  shell.store = false;
  shell.back = null;
  shell.shown++;
}

export function registerCommand(command: Command): void {
  shell.commands = [...shell.commands.filter((c) => c.id !== command.id), command];
}

/** Removes every command whose id starts with `prefix`, such as a view's. */
export function unregisterCommands(prefix: string): void {
  shell.commands = shell.commands.filter((c) => !c.id.startsWith(prefix));
}

let noticeTimer: ReturnType<typeof setTimeout> | undefined;

export function notify(message: string): void {
  shell.notice = message;
  clearTimeout(noticeTimer);
  noticeTimer = setTimeout(() => (shell.notice = null), 4000);
}

const senders = new Map<string, (message: ShellMessage) => void>();
const waiting = new Map<string, ShellMessage[]>();

/** Registers a connected view's sender and hands it what waited for it. Returns the undo. */
export function connected(view: string, send: (message: ShellMessage) => void): () => void {
  senders.set(view, send);
  for (const message of waiting.get(view) ?? []) send(message);
  waiting.delete(view);
  return () => senders.delete(view);
}

/** Sends a view a message now, or once it connects. */
export function deliver(view: string, message: ShellMessage): void {
  const send = senders.get(view);
  if (send) send(message);
  else waiting.set(view, [...(waiting.get(view) ?? []), message]);
}
