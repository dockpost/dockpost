const KEY = "dockpost.setup";

/** The first-run setup's steps, in order; each names its strings under `setup.<step>`. */
export const STEPS = ["welcome", "updates", "accounts", "addons"] as const;

/** Whether the setup still has to run: never finished or skipped, and no account yet. */
export const setupPending = (storage: Pick<Storage, "getItem">, accounts: number) =>
  storage.getItem(KEY) !== "done" && accounts === 0;

export const finishSetup = (storage: Pick<Storage, "setItem">) => storage.setItem(KEY, "done");
