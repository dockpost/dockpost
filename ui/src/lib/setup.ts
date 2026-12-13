import { latestRelease } from "./addons";
import type { InstalledAddon, RegistryIndex } from "./core";

const KEY = "dockpost.setup";

/** The first-run setup's steps, in order; each names its strings under `setup.<step>`. */
export const STEPS = ["welcome", "updates", "addons", "accounts"] as const;

/** Whether the setup still has to run: never finished or skipped, and no account yet. */
export const setupPending = (storage: Pick<Storage, "getItem">, accounts: number) =>
  storage.getItem(KEY) !== "done" && accounts === 0;

export const finishSetup = (storage: Pick<Storage, "setItem">) => storage.setItem(KEY, "done");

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
