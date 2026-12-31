import { resolveLanguage, translate } from "@dockpost/sdk/i18n";

import { CATALOGS } from "./catalogs";

const KEY = "dockpost.language";

/** The user's choice; null follows the system. */
export const language = $state({ chosen: localStorage.getItem(KEY) });

export const systemLanguage = () => navigator.language || "en";

/** The language the user wants, before any add-on resolves it against its own. */
export const wanted = () => language.chosen ?? systemLanguage();

export function chooseLanguage(tag: string | null): void {
  language.chosen = tag;
  if (tag) localStorage.setItem(KEY, tag);
  else localStorage.removeItem(KEY);
}

/** A shell string in the current language; reactive where Svelte reads it. */
export const t = (key: string, params?: Record<string, string | number>) => translate(CATALOGS, wanted())(key, params);

/** The language a view gets: the wanted one if its manifest lists it, else its base or English. */
export const viewLanguage = (languages: readonly string[]) => resolveLanguage(wanted(), languages);

/** A language's own name, such as "Deutsch". */
export const languageName = (tag: string) => new Intl.DisplayNames([tag], { type: "language" }).of(tag) ?? tag;

/** A permission as the user reads it, or as it is when no string names it. */
export function permissionText(p: string): string {
  const key = `permission.${p}`;
  const text = t(key);
  return text === key ? p : text;
}

/** Dockpost's own add-ons, whose names and descriptions the shell translates; the registry's are English. */
const OWN_NAMES: Record<string, string> = {
  "dockpost.mail-classic": "contract.mail.store",
  "dockpost.calendar": "contract.calendar.store",
  "dockpost.tasks": "contract.tasks.store",
  "dockpost.contacts": "contract.contacts.store",
  "dockpost.newsletters": "addon.newsletters",
};

export const addonName = (id: string, name: string) => (Object.hasOwn(OWN_NAMES, id) ? t(OWN_NAMES[id]!) : name);

export function addonDescription(id: string, description: string): string {
  const key = `addon.${id}`;
  const text = t(key);
  return text === key ? description : text;
}

/** What an add-on that connects accounts handles, naming the kinds of data it `provides`. */
export function handles(provides: string[] = []): string {
  const kinds = provides.filter((c) => c.endsWith(".store")).map((c) => t(`contract.${c}`));
  const list = new Intl.ListFormat(wanted(), { type: "unit" }).format(kinds);
  return t("addons.signsIn", { what: list && ` (${list})` });
}
