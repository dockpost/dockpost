import { isNewer, latestRelease } from "./addons";
import type { InstalledAddon, RegistryIndex } from "./core";

type Listing = RegistryIndex["addons"][number];

/** An add-on as the store shows it: once, whether installed, listed or both. */
export interface StoreItem {
  id: string;
  name: string;
  installed: InstalledAddon | null;
  listing: Listing | null;
  /** The newest version this Dockpost can run; none means the add-on needs a newer Dockpost. */
  release: Listing["versions"][number] | null;
  /** Whether `release` is newer than the installed version. */
  update: boolean;
}

/** The listed add-ons in the registry's order, then installed ones it does not list. */
export function storeItems(installed: InstalledAddon[], registry: RegistryIndex | null): StoreItem[] {
  const listings = registry?.addons ?? [];
  const listed = listings.map((listing) => {
    const addon = installed.find((a) => a.id === listing.id) ?? null;
    const release = listing.versions.length ? latestRelease(listing) : null;
    return {
      id: listing.id,
      name: listing.name,
      installed: addon,
      listing,
      release,
      update: !!addon && !!release && isNewer(release.version, addon.version),
    };
  });
  const others = installed
    .filter((a) => !listings.some((l) => l.id === a.id))
    .map((a) => ({ id: a.id, name: a.title, installed: a, listing: null, release: null, update: false }));
  return [...listed, ...others];
}

/** The items whose name, description or author holds every word of `query`. */
export function matching(items: StoreItem[], query: string): StoreItem[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  return items.filter(({ name, listing }) => {
    const text = [name, listing?.description, listing?.author].join(" ").toLowerCase();
    return words.every((word) => text.includes(word));
  });
}

/** A listing's icon as a URL; the registry's CI keeps icons to ASCII, which btoa needs. */
export const iconUrl = (svg: string | null | undefined) =>
  svg && /^[\x20-\x7e\s]*$/.test(svg) ? `data:image/svg+xml;base64,${btoa(svg)}` : null;
