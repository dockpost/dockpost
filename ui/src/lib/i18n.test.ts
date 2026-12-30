import { errorText, translate } from "@dockpost/sdk/i18n";
import { describe, expect, it } from "vitest";

import { CATALOGS } from "./catalogs";
import de from "./locales/de.json";
import en from "./locales/en.json";

describe("shell strings", () => {
  it.each(Object.entries(CATALOGS))("are complete in %s, with English's placeholders and every plural form", (tag, strings) => {
    const base = (key: string) => key.replace(/\.(zero|one|two|few|many|other)$/, "");
    const placeholders = (text: string) => [...new Set(text.match(/\{\w+\}/g))].sort();
    expect([...new Set(Object.keys(strings).map(base))].sort()).toEqual([...new Set(Object.keys(en).map(base))].sort());

    const english: Record<string, string> = en;
    const forms = new Intl.PluralRules(tag).resolvedOptions().pluralCategories;
    for (const [key, text] of Object.entries(strings)) {
      const name = base(key);
      expect(placeholders(text), key).toEqual(placeholders(english[name] ?? english[`${name}.other`]!));
      if (key !== name) for (const form of forms) expect(strings, key).toHaveProperty([`${name}.${form}`]);
    }
  });

  it("translate the core's errors, falling back to its English message", () => {
    const t = translate(CATALOGS, "de");
    const signIn = { code: "unauthorized", message: "the server rejected the sign-in", values: {} };
    const sync = { code: "unreachable", message: "the server is unreachable: timeout", values: { detail: "timeout" } };
    const unknown = { code: "something-new", message: "something new happened", values: {} };

    expect(errorText(t, signIn)).toBe(de["error.unauthorized"]);
    expect(t("accounts.syncFailed", { error: errorText(t, sync) })).toBe(
      "Synchronisierung fehlgeschlagen: Der Server ist nicht erreichbar (timeout)",
    );
    expect(errorText(t, unknown)).toBe("something new happened");
  });
});
