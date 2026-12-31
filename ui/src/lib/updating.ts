import { needsConsent } from "./addons";
import { type AddonSummary, errorMessage, inspectAddon, installAddon, registryDownload } from "./core";
import type { StoreItem } from "./store";

/** What came of a round of updates: `asking` is the first that needs the user's consent. */
export interface Updated {
  done: { id: string; name: string; version: string }[];
  asking: { bytes: Uint8Array; summary: AddonSummary } | null;
  failed: string[];
}

/** Installs every update that asks for nothing new; one that fails leaves the installed version. */
export async function updateAddons(items: StoreItem[], before: (id: string, version: string) => void): Promise<Updated> {
  const updated: Updated = { done: [], asking: null, failed: [] };
  for (const { id, name, release } of items.filter((i) => i.update)) {
    const { version } = release!;
    before(id, version);
    try {
      const bytes = await registryDownload(id, version);
      const summary = await inspectAddon(bytes);
      if (needsConsent(summary)) updated.asking ??= { bytes, summary };
      else {
        await installAddon(bytes);
        updated.done.push({ id, name, version });
      }
    } catch (e) {
      updated.failed.push(`${name}: ${errorMessage(e)}`);
    }
  }
  return updated;
}
