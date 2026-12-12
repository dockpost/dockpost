import type { Recipient } from "@dockpost/sdk";

import { lang, t } from "./i18n.svelte";

export const sender = (email: { from: Recipient[] }) => email.from[0]?.name || email.from[0]?.email || t("noSender");

export const when = (iso: string) => new Date(iso).toLocaleString(lang.current, { dateStyle: "short", timeStyle: "short" });

/** What a message window is opened with: the reference, and what its header shows at once. */
export interface MessageWindow {
  account: string;
  email: string;
  subject: string;
  from: Recipient[];
  receivedAt: string;
}

export function isMessageWindow(data: unknown): data is MessageWindow {
  const d = data as MessageWindow | null;
  return (
    typeof d?.account === "string" &&
    typeof d.email === "string" &&
    typeof d.subject === "string" &&
    Array.isArray(d.from) &&
    typeof d.receivedAt === "string"
  );
}
