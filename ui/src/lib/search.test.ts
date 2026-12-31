import type { CalendarEvent, Contact, Email, Task } from "@dockpost/sdk";
import { describe, expect, it } from "vitest";

import { hits, type SearchResults, withServer } from "./search";

const email = { id: "m1", subject: "", from: [{ name: null, email: "alex@example.com" }], receivedAt: "2026-12-01T10:00:00Z" } as unknown as Email;
const event = { account: "a", id: "e1", title: "Holiday", allDay: true, start: "2026-12-24", location: "Home" } as CalendarEvent;
const task = { account: "a", id: "t1", title: "Milk", due: null } as Task;
const contact = { account: "a", id: "c1", name: "Alex Smith", company: "Example", emails: [] as Contact["emails"] } as Contact;
const mailbox = { account: "a", accountName: "jane@example.com", mailbox: "f1", name: "Travel" };
const results: SearchResults = { moreEmails: false, emails: [{ account: "a", email }], mailboxes: [mailbox], events: [event], tasks: [task], contacts: [contact] };
const views = [
  { id: "dockpost.mail-classic", slot: "mail.view" },
  { id: "dockpost.calendar", slot: "calendar.view" },
  { id: "dockpost.contacts", slot: "contacts.view" },
];

describe("search hits", () => {
  it("hands each kind to the view that shows it, and drops kinds no view shows", () => {
    const found = hits(results, views, "en", "(untitled)");
    expect(found.map((h) => [h.group, h.view])).toEqual([
      ["folders", "dockpost.mail-classic"],
      ["mail", "dockpost.mail-classic"],
      ["calendar", "dockpost.calendar"],
      ["contacts", "dockpost.contacts"],
    ]);
    expect(found[3]!.detail).toBe("Example");
    expect(found[1]!.show).toEqual({ kind: "email", account: "a", email });
  });

  it("adds what only the server found below the rest", () => {
    const other = { ...email, id: "m2" } as Email;
    const server = { emails: [{ account: "a", email: other }, { account: "a", email }, { account: "b", email }], moreEmails: true };
    const all = withServer(results, server);
    expect(all.emails.map((hit) => [hit.account, hit.email.id])).toEqual([["a", "m1"], ["a", "m2"], ["b", "m1"]]);
    expect(all.moreEmails).toBe(true);
    expect(all.events).toBe(results.events);
  });

  it("names untitled items and keeps an all-day date on its day", () => {
    const [, mail, holiday] = hits(results, views, "en", "(untitled)");
    expect(mail!.title).toBe("(untitled)");
    expect(mail!.detail).toContain("alex@example.com");
    expect(holiday!.detail).toBe("Dec 24, 2026 · Home");
  });
});
