import type { CalendarEvent, Contact, Email, Events, Task } from "@dockpost/sdk";

/** What the core's search found, in the shapes the SDK gives views. */
export interface SearchResults {
  emails: { account: string; email: Email }[];
  /** There are more emails than these. */
  moreEmails: boolean;
  mailboxes: { account: string; accountName: string; mailbox: string; name: string }[];
  events: CalendarEvent[];
  tasks: Task[];
  contacts: Contact[];
}

/** `results` with the emails a server found on top, after those it has: no row the user sees moves up or down. */
export function withServer(results: SearchResults, server: Pick<SearchResults, "emails" | "moreEmails">): SearchResults {
  const known = new Set(results.emails.map(({ account, email }) => `${account} ${email.id}`));
  return {
    ...results,
    emails: [...results.emails, ...server.emails.filter(({ account, email }) => !known.has(`${account} ${email.id}`))],
    moreEmails: results.moreEmails || server.moreEmails,
  };
}

export type Group = "folders" | "mail" | "calendar" | "tasks" | "contacts";

/** One search result in the top bar, and what picking it shows in which view. */
export interface Hit {
  id: string;
  group: Group;
  title: string;
  detail: string;
  view: string;
  show: Events["show"];
}

/** A day such as `2026-12-24` stays that day; an instant shows in local time. */
function date(iso: string, language: string, withTime: boolean): string {
  const day = /^\d{4}-\d{2}-\d{2}$/.test(iso);
  return new Date(iso).toLocaleString(language, {
    dateStyle: "medium",
    ...(withTime && !day ? { timeStyle: "short" } : {}),
    ...(day ? { timeZone: "UTC" } : {}),
  });
}

/**
 * The results as top bar entries, each for the view that provides its kind; kinds no
 * installed view shows are left out. `untitled` names what has no subject or title.
 */
export function hits(
  results: SearchResults,
  views: readonly { id: string; slot: string | null }[],
  language: string,
  untitled: string,
): Hit[] {
  const viewFor = (slot: string) => views.find((v) => v.slot === slot)?.id;
  const mail = viewFor("mail.view");
  const calendar = viewFor("calendar.view");
  const tasks = viewFor("tasks.view");
  const contacts = viewFor("contacts.view");
  return [
    ...(mail
      ? results.mailboxes.map(({ account, accountName, mailbox, name }) => ({
          id: `mailbox-${account}-${mailbox}`,
          group: "folders" as const,
          title: name,
          detail: accountName,
          view: mail,
          show: { kind: "mailbox" as const, account, mailbox },
        }))
      : []),
    ...(mail
      ? results.emails.map(({ account, email }) => ({
          id: `email-${account}-${email.id}`,
          group: "mail" as const,
          title: email.subject || untitled,
          detail: [email.from[0]?.name || email.from[0]?.email, date(email.receivedAt, language, false)].filter(Boolean).join(" · "),
          view: mail,
          show: { kind: "email" as const, account, email },
        }))
      : []),
    ...(calendar
      ? results.events.map((event) => ({
          id: `event-${event.account}-${event.id}`,
          group: "calendar" as const,
          title: event.title || untitled,
          detail: [date(event.start, language, !event.allDay), event.location].filter(Boolean).join(" · "),
          view: calendar,
          show: { kind: "event" as const, event },
        }))
      : []),
    ...(tasks
      ? results.tasks.map((task) => ({
          id: `task-${task.account}-${task.id}`,
          group: "tasks" as const,
          title: task.title || untitled,
          detail: task.due ? date(task.due, language, false) : "",
          view: tasks,
          show: { kind: "task" as const, task },
        }))
      : []),
    ...(contacts
      ? results.contacts.map((contact) => ({
          id: `contact-${contact.account}-${contact.id}`,
          group: "contacts" as const,
          title: contact.name || untitled,
          detail: contact.emails[0]?.value ?? contact.company,
          view: contacts,
          show: { kind: "contact" as const, contact },
        }))
      : []),
  ];
}
