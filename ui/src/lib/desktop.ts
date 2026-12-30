/** Notifications about new mail and events, and running on in the background; on unless turned off. */
export type DesktopChoice = "notifications" | "reminders" | "background";

type Reads = Pick<Storage, "getItem">;

const key = (choice: DesktopChoice) => `dockpost.${choice}`;

export const desktopEnabled = (storage: Reads, choice: DesktopChoice) => storage.getItem(key(choice)) !== "off";

export const setDesktopEnabled = (storage: Pick<Storage, "setItem">, choice: DesktopChoice, enabled: boolean) =>
  storage.setItem(key(choice), enabled ? "on" : "off");

const DATE = { day: "d", month: "m", year: "Y" } as Record<string, string | undefined>;

/** How the language writes times and dates, as `strftime` patterns the app can fill in itself. */
export function patterns(language: string) {
  // A time and a day whose digits show whether a zero comes first.
  const sample = new Date(2027, 1, 3, 9, 5);
  const pattern = (options: Intl.DateTimeFormatOptions, one: (part: Intl.DateTimeFormatPart) => string | undefined) =>
    new Intl.DateTimeFormat(language, options)
      .formatToParts(sample)
      .map((part) => one(part) ?? part.value.replaceAll("%", "%%"))
      .join("");
  const digits = (part: Intl.DateTimeFormatPart, name: string) => (part.value.length > 1 ? `%${name}` : `%-${name}`);
  const twelve = new Intl.DateTimeFormat(language, { timeStyle: "short" }).resolvedOptions().hour12;
  const time = pattern({ timeStyle: "short" }, (part) => {
    if (part.type === "minute") return "%M";
    if (part.type === "dayPeriod") return "%p";
    if (part.type === "hour") return digits(part, twelve ? "I" : "H");
  });
  const date = pattern({ day: "numeric", month: "numeric", year: "numeric" }, (part) => {
    const name = DATE[part.type];
    return name && digits(part, name);
  });
  return { time, date };
}

/** What the app needs to know: the choices, and its words in the user's language. */
export const desktopSettings = (storage: Reads, t: (key: string, params?: Record<string, string>) => string, language: string) => ({
  notify: desktopEnabled(storage, "notifications"),
  remind: desktopEnabled(storage, "reminders"),
  background: desktopEnabled(storage, "background"),
  open: t("tray.open"),
  quit: t("command.quit"),
  several: t("notice.several"),
  noSubject: t("notice.noSubject"),
  noTitle: t("notice.noTitle"),
  ...patterns(language),
  running: t("notice.running"),
});
