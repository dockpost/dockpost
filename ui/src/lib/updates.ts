const KEY = "dockpost.updates";

/** Whether Dockpost looks for a new version at start; on unless the user turned it off. */
export const updatesEnabled = (storage: Pick<Storage, "getItem">) => storage.getItem(KEY) !== "off";

export const setUpdatesEnabled = (storage: Pick<Storage, "setItem">, enabled: boolean) =>
  storage.setItem(KEY, enabled ? "on" : "off");

const ADDONS_KEY = "dockpost.addonUpdates";

/** Whether add-ons update on their own at start, which needs the look for new versions. */
export const addonUpdatesEnabled = (storage: Pick<Storage, "getItem">) => storage.getItem(ADDONS_KEY) !== "off";

export const setAddonUpdatesEnabled = (storage: Pick<Storage, "setItem">, enabled: boolean) =>
  storage.setItem(ADDONS_KEY, enabled ? "on" : "off");
