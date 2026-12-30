/** The languages the shell itself comes in: one file each, named by its tag. */
export const CATALOGS = Object.fromEntries(
  Object.entries(import.meta.glob<Record<string, string>>("./locales/*.json", { eager: true, import: "default" })).map(
    ([path, strings]) => [path.slice(path.lastIndexOf("/") + 1, -".json".length), strings],
  ),
);
