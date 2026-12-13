import { latestRelease } from "./addons";
import type { InstalledAddon, RegistryIndex } from "./core";

const KEY = "dockpost.setup";

/** The first-run setup's steps, in order; each names its strings under `setup.<step>`. */
export const STEPS = ["welcome", "updates", "addons", "accounts"] as const;

/** Whether the setup still has to run: never finished or skipped, and no account yet. */
export const setupPending = (storage: Pick<Storage, "getItem">, accounts: number) =>
  storage.getItem(KEY) !== "done" && accounts === 0;

export const finishSetup = (storage: Pick<Storage, "setItem">) => storage.setItem(KEY, "done");

/** Set once the user chose their add-ons, in the setup or by the move below. */
const CHOSEN = "dockpost.addons";

export const addonsChosen = (storage: Pick<Storage, "getItem">) => storage.getItem(CHOSEN) !== null;
export const markAddonsChosen = (storage: Pick<Storage, "setItem">) => storage.setItem(CHOSEN, "registry");

/**
 * The add-ons Dockpost 0.2 came with. An installation from then gets them from the
 * registry once, so nothing it had disappears (docs/decisions/0010).
 */
export const FORMERLY_BUILT_IN = ["dockpost.mail-classic", "dockpost.calendar", "dockpost.tasks", "dockpost.jmap", "dockpost.graph"];

/** Which of them to install, at which version, and which the registry does not list. */
export function moveFromBuiltIn(index: RegistryIndex, installed: Pick<InstalledAddon, "id">[]) {
  const wanted = FORMERLY_BUILT_IN.filter((id) => !installed.some((a) => a.id === id));
  const listed = (id: string) => index.addons.find((l) => l.id === id && l.versions.length);
  return {
    install: wanted.flatMap((id) => {
      const listing = listed(id);
      return listing ? [{ listing, release: latestRelease(listing) }] : [];
    }),
    unlisted: wanted.filter((id) => !listed(id)),
  };
}

type Listing = RegistryIndex["addons"][number];

/** A recommended add-on the setup offers, with the version it would install. */
export interface Offer {
  listing: Listing;
  release: Listing["versions"][number];
}

/** The add-ons the registry recommends that are not installed yet. */
export const offers = (index: RegistryIndex, installed: Pick<InstalledAddon, "id">[]): Offer[] =>
  index.addons
    .filter((l) => l.recommended && l.versions.length && !installed.some((a) => a.id === l.id))
    .map((listing) => ({ listing, release: latestRelease(listing) }));

/** What Dockpost lacks with only these add-ons: a provider to sign in, a view for mail. */
export const missing = (installed: Pick<InstalledAddon, "provides" | "signsIn">[]) => ({
  provider: !installed.some((a) => a.signsIn),
  mailView: !installed.some((a) => a.provides.includes("mail.view")),
});
