/** Notifications about new mail and running on in the background; both on unless turned off. */
export type DesktopChoice = "notifications" | "background";

type Reads = Pick<Storage, "getItem">;

const key = (choice: DesktopChoice) => `dockpost.${choice}`;

export const desktopEnabled = (storage: Reads, choice: DesktopChoice) => storage.getItem(key(choice)) !== "off";

export const setDesktopEnabled = (storage: Pick<Storage, "setItem">, choice: DesktopChoice, enabled: boolean) =>
  storage.setItem(key(choice), enabled ? "on" : "off");

/** What the app needs to know: the choices, and its words in the user's language. */
export const desktopSettings = (storage: Reads, t: (key: string, params?: Record<string, string>) => string) => ({
  notify: desktopEnabled(storage, "notifications"),
  background: desktopEnabled(storage, "background"),
  open: t("tray.open"),
  quit: t("command.quit"),
  several: t("notice.several"),
  noSubject: t("notice.noSubject"),
  running: t("notice.running"),
});
