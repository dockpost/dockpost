/**
 * The add-on SDK: what an add-on view uses to reach the core. Calls are checked
 * against the permissions in the add-on's manifest; refused calls reject.
 */

import { type ErrorInfo, PROTOCOL, isConnect, type ReadyMessage, type Request, type ShellMessage, shellKey } from "./protocol.js";

export { type Catalogs, errorText, resolveLanguage, translate } from "./i18n.js";
export type { ErrorInfo } from "./protocol.js";

/** How a core call rejects; `code` is stable, see ErrorInfo. */
export class DockpostError extends Error implements ErrorInfo {
  readonly code: string;
  readonly values: Record<string, string>;

  constructor(info: ErrorInfo) {
    super(info.message);
    this.name = "DockpostError";
    this.code = info.code;
    this.values = info.values ?? {};
  }
}

export interface Account {
  id: string;
  name: string;
  server: string;
  /** Its first mail sync is still running: more messages are on their way. Since `mail.store` 1.4. */
  firstSync: boolean;
  /** The name others see on messages from it; empty if the user set none. Since `mail.store` 1.6. */
  senderName: string;
  /** The plain text to put below messages from it, or empty. Since `mail.store` 1.6. */
  signature: string;
  /**
   * What the account can do beyond reading and writing mail: `folders`, creating and changing
   * folders, and `rules`, sorting incoming mail on the server. Since `mail.store` 1.9. `source`,
   * showing and saving messages as they were sent, since 1.12.
   */
  features: ("folders" | "rules" | "source")[];
}

/**
 * A rule by which the server sorts incoming mail. `from`, `to` (`Cc` included) and `subject`
 * name texts to look for, in any case: one of each list that is not empty has to be there.
 * Since `mail.store` 1.9.
 */
export interface Rule {
  /** Missing for a new rule. */
  id?: string;
  enabled: boolean;
  from: string[];
  to: string[];
  subject: string[];
  /** The folder the email goes to instead of the inbox. */
  moveTo: string | null;
  markSeen: boolean;
}

export interface Mailbox {
  id: string;
  name: string;
  parent: string | null;
  /** `snoozed` holds what waits until its time (since `mail.store` 1.11). */
  role: "inbox" | "archive" | "drafts" | "sent" | "junk" | "trash" | "snoozed" | null;
  sortOrder: number;
  total: number;
  unread: number;
}

export interface Address {
  name: string | null;
  email: string;
}

export interface Email {
  id: string;
  thread: string;
  mailboxes: string[];
  flags: { seen: boolean; flagged: boolean; answered: boolean; draft: boolean };
  from: Address[];
  to: Address[];
  subject: string;
  /** RFC 3339. */
  receivedAt: string;
  preview: string;
  size: number;
  hasAttachment: boolean;
  /**
   * RFC 3339. Until when it waits in the snoozed folder; once it is back in the inbox, when it
   * came back, by which lists sort it. Since `mail.store` 1.11.
   */
  snoozedUntil?: string | null;
}

/** A sender whose messages can be unsubscribed from. Since `mail.store` 1.11. */
export interface Newsletter {
  account: string;
  address: string;
  name: string | null;
  /** How many of its messages from the last year are on this device. */
  count: number;
  /** When the newest came (RFC 3339), and which it is, such as for `mail.unsubscribe()`. */
  last: string;
  email: string;
}

export interface EmailPage {
  account: string;
  mailbox: string;
  offset?: number;
  limit?: number;
  /**
   * Pages through conversations: `offset` and `limit` count those with a message in the
   * mailbox, and each comes with its messages from other mailboxes, told apart by `mailboxes`.
   * Drafts and what is in the trash or junk are left out unless they are in this mailbox.
   * Since `mail.store` 1.7.
   */
  conversations?: boolean;
}

export interface EmailRef {
  account: string;
  email: string;
}

/** A message rendered for display: load `url` into an iframe with `sandbox=""`. */
export interface RenderedMessage {
  url: string;
  /** The message has remote images that were not loaded. */
  remoteBlocked: boolean;
  /** The sender is trusted with remote images. */
  remoteAllowed: boolean;
}

/** Whom a message went to. Since `mail.store` 1.4. */
export interface Recipients {
  to: Address[];
  cc: Address[];
  /** Only in messages the user wrote. */
  bcc: Address[];
  /** Where the sender wants answers; empty means the sender's own address. */
  replyTo: Address[];
}

/**
 * What the user can do with an invitation: answer it, put the event into the calendar without
 * telling anyone (`added`), or take a cancelled meeting out of it (`removed`).
 */
export type InvitationAction = "accepted" | "tentative" | "declined" | "added" | "removed";

/** A meeting a message invites to. Everything in it is the sender's. Since `mail.store` 1.13. */
export interface Invitation {
  /** `event` asks for no answer, such as a ticket or an invitation of someone else. */
  kind: "request" | "event" | "cancelled";
  /**
   * `changed` since the user answered or put it into the calendar; `outdated` if a later message
   * replaced this one.
   */
  state: "new" | "changed" | "outdated";
  title: string;
  location: string;
  /** Who gets the answer; not always who sent the message. */
  organizer: Address | null;
  allDay: boolean;
  /** As in `CalendarEvent`: an instant, or a date if `allDay`; `end` is not included. */
  start: string;
  end: string;
  /** How it repeats; null if it does not, or in a way that takes more words. */
  recurrence: {
    frequency: "daily" | "weekly" | "monthly" | "yearly";
    interval: number;
    count: number | null;
    /** The last date it may fall on. */
    until: string | null;
  } | null;
  /** What the user answered last, as far as Dockpost knows, also to an earlier version. */
  answer: InvitationAction | null;
  /** What they can do now. */
  actions: InvitationAction[];
  /** Null if the account has no calendar for it, or its server takes care of that. */
  inCalendar: boolean | null;
  /** Whether something else is in the user's calendars then; null if that is not known. */
  busy: boolean | null;
}

/** What a guest answered to an invitation of the user's. Since `mail.store` 1.14. */
export interface GuestAnswer {
  kind: "answer";
  guest: Address;
  answer: "accepted" | "tentative" | "declined";
  /**
   * `noted` on the event; `outdated` if the event or a newer answer came after it; `doubtful` if
   * someone else sent it than the guest it names, or that is no guest of the event; `unknown` if
   * the server takes care of it, or the event is not here.
   */
  state: "noted" | "outdated" | "doubtful" | "unknown";
  title: string;
  allDay: boolean;
  /** As in `Invitation`; null if neither the message nor the calendar says. */
  start: string | null;
  end: string | null;
}

/** What a message says, such as to quote it. Since `mail.store` 1.4. */
export interface MessageContent {
  /** Its formatting, lists, quotes and links, sanitized: safe to put into an editor. */
  html: string | null;
  text: string | null;
}

/** A file attached to an email. Since `mail.store` 1.2. */
export interface Attachment {
  id: string;
  /** The file name the sender gave, if any. */
  name: string | null;
  /** Such as `application/pdf`. */
  type: string;
  /** In bytes. */
  size: number;
  /** An image the message shows in its text, so it need not be listed. Since `mail.store` 1.8. */
  embedded: boolean;
  /** Whether `mail.openAttachment()` takes it: a type that runs nothing. Since `mail.store` 1.10. */
  opens: boolean;
}

/** Changes to one email; leave out what stays as it is. Moving replaces `mailboxes`. */
export interface EmailUpdate extends EmailRef {
  mailboxes?: string[];
  seen?: boolean;
  flagged?: boolean;
}

export interface Recipient {
  name?: string | null;
  email: string;
}

/** A message being written. */
export interface OutgoingMessage {
  to: Recipient[];
  cc?: Recipient[];
  bcc?: Recipient[];
  subject: string;
  /** The plain text; with `html`, its plain-text alternative. */
  text: string;
  /**
   * The formatted body, sanitized by the core: formatting, lists, quotes and links. Providers
   * that cannot send HTML send `text` alone. Since `mail.store` 1.1.
   */
  html?: string | null;
  /** The email this one answers, for the thread headers. */
  replyToEmail?: string | null;
}

/** A draft kept on this device; `saved` once the server has its latest version. */
export interface Draft {
  id: string;
  message: OutgoingMessage;
  saved: boolean;
  /** Its copy among the server's emails, if saved. */
  remoteId: string | null;
  /** The files attached to it, in the order they were added. Since `mail.store` 1.3. */
  files: DraftFile[];
}

/** A file attached to a draft. Its content stays with the core. Since `mail.store` 1.3. */
export interface DraftFile {
  id: number;
  name: string;
  /** Such as `application/pdf`. */
  type: string;
  /** In bytes. */
  size: number;
}

/**
 * How a message offers to leave the mailing list it came from: `one-click` does it at once,
 * `web` opens a page, `mail` takes a message. Since `mail.store` 1.5.
 */
export interface UnsubscribeWay {
  how: "one-click" | "web" | "mail";
  /** Whom it tells: a host such as `lists.example.com`, or an address. */
  target: string;
}

/** A message waiting to be sent. A `failed` one was refused and waits for the user. */
export interface QueuedMessage {
  id: number;
  subject: string;
  to: Recipient[];
  attempts: number;
  error: ErrorInfo | null;
  failed: boolean;
  /** When it goes out, if it is held back until then (RFC 3339). Since `mail.store` 1.5. */
  sendAt: string | null;
  /** The server's copy of its draft, which stays until it is sent. Since `mail.store` 1.5. */
  remoteId: string | null;
}

export interface Calendar {
  account: string;
  id: string;
  name: string;
  /** A CSS colour such as `#3555e0`, if the server has one. */
  color: string | null;
  /** Where new events go unless the user picks another calendar. */
  isDefault: boolean;
  readOnly: boolean;
  /** Whether its events can have reminders. Since `calendar.store` 1.1. */
  reminders?: boolean;
  /** Whether its events can have guests. Since `calendar.store` 1.2. */
  guests?: boolean;
}

/** Someone invited to an event. Since `calendar.store` 1.2. */
export interface Guest extends Address {
  response: "none" | "accepted" | "tentative" | "declined";
}

/**
 * One occurrence: a single event or one instance of a series. Timed events have instants
 * (RFC 3339, UTC); all-day events have dates (`2026-12-24`). `end` is not included.
 */
export interface CalendarEvent {
  account: string;
  id: string;
  calendar: string;
  /** The series this occurrence belongs to. */
  series: string | null;
  title: string;
  location: string;
  description: string;
  allDay: boolean;
  start: string;
  end: string;
  /** The IANA time zone it was planned in, such as `Europe/Berlin`. */
  timeZone: string | null;
  busy: boolean;
  /**
   * How many minutes before its start Dockpost reminds the user, the nearest first; an all-day
   * event starts at midnight. Since `calendar.store` 1.1.
   */
  reminders?: number[];
  /** Who invited to it; null for an event without guests. Since `calendar.store` 1.2. */
  organizer?: Address | null;
  /**
   * False for a meeting of someone else: offer no changes but to its reminders, and removing it.
   * Since `calendar.store` 1.2.
   */
  isOrganizer?: boolean;
  /** Without the organizer. Since `calendar.store` 1.2. */
  guests?: Guest[];
}

export interface Recurrence {
  frequency: "daily" | "weekly" | "monthly" | "yearly";
  /** Every n days, weeks, months or years; 1 if left out. */
  interval?: number;
  /** The last date it may fall on, such as `2027-06-30`. */
  until?: string;
  count?: number;
}

/** An event to create, or what an existing one becomes. Times as in CalendarEvent. */
export interface EventDetails {
  calendar: string;
  title: string;
  location?: string;
  description?: string;
  allDay?: boolean;
  start: string;
  end: string;
  timeZone?: string;
  /** True if left out. */
  busy?: boolean;
  /** Only when creating, or changing a whole series. */
  recurrence?: Recurrence;
  /**
   * As in CalendarEvent, for a calendar with `reminders`. Left out, an event keeps its own and a
   * new one gets the server's defaults. Since `calendar.store` 1.1.
   */
  reminders?: number[];
  /**
   * Everyone to invite, for a calendar with `guests`; the user's own address is left out. They get
   * an invitation, those no longer in the list a cancellation, so tell the user before. Left out,
   * the guests stay. A series has the same ones each time. Since `calendar.store` 1.2. Needs
   * `calendar:invite`, unless it is empty.
   */
  guests?: Address[];
}

export interface TaskList {
  account: string;
  id: string;
  name: string;
  /** Where new tasks go unless the user picks another list. */
  isDefault: boolean;
}

export interface Task {
  account: string;
  id: string;
  list: string;
  title: string;
  notes: string;
  /** The day it is due, such as `2026-12-24`. */
  due: string | null;
  done: boolean;
  important: boolean;
}

/** A task to create, or what an existing one becomes; a task stays in its list. */
export interface TaskDetails {
  /** Only when creating. */
  list?: string;
  title: string;
  notes?: string;
  due?: string | null;
  done?: boolean;
  important?: boolean;
  /** The user's IANA time zone, for servers that keep a due day as a moment. */
  timeZone?: string;
}

export interface AddressBook {
  account: string;
  id: string;
  name: string;
  /** Where new contacts go unless the user picks another book. */
  isDefault: boolean;
  readOnly: boolean;
}

/** An address or a number. Only a phone number can be `mobile`. */
export interface ContactEntry {
  /** Tells entries apart on the server; keep it when changing one, leave it out for a new one. */
  id?: string;
  label: "home" | "work" | "mobile" | "other";
  value: string;
}

export interface PostalAddress {
  id?: string;
  label: "home" | "work" | "other";
  street: string;
  postcode: string;
  town: string;
  region: string;
  country: string;
}

/** What can be said about a contact. A new one needs a name, a company or an email address. */
export interface ContactDetails {
  /** The full name; made from `given` and `surname` when only those are given. */
  name?: string;
  given?: string;
  surname?: string;
  company?: string;
  jobTitle?: string;
  emails?: ContactEntry[];
  phones?: ContactEntry[];
  addresses?: PostalAddress[];
  /** `1980-02-29`, or `--02-29` without the year. Empty if unknown. */
  birthday?: string;
  notes?: string;
}

export interface Contact extends Required<ContactDetails> {
  account: string;
  id: string;
  book: string;
  /** The server knows more, such as a photo, which Dockpost does not show and leaves alone. */
  more: boolean;
}

/** Whether a change applies to one occurrence or to its whole series. */
export type Scope = "occurrence" | "series";

/** An entry in the shell's command palette; `shortcut` is only shown, the view handles it. */
export interface Command {
  id: string;
  title: string;
  shortcut?: string;
}

/** An email handed to another add-on's action. */
export interface EmailData {
  account: string;
  email: string;
  subject: string;
  from: Address[];
  /** RFC 3339. */
  receivedAt: string;
  preview: string;
}

/** What each kind of action takes. */
export interface ActionData {
  email: EmailData;
  /** Someone to write to. Since 1.14. */
  address: Address;
  /** A day to show. Since 1.17. */
  date: DateData;
}

/** A day handed to another add-on's action. */
export interface DateData {
  /** Such as `2026-12-24`. */
  date: string;
}

/** An action another view offers, titled in the user's language. */
export interface Action {
  addon: string;
  id: string;
  title: string;
}

/** The sender and preview of an email, as a note for what an action makes from it. */
export function emailNote(email: EmailData): string {
  const from = email.from.map((a) => (a.name ? `${a.name} <${a.email}>` : a.email)).join(", ");
  return `${from}\n\n${email.preview}`.trim();
}

export interface Events {
  /** Some of an account's mail arrived and more is coming, as in its first sync. Since `mail.store` 1.4. */
  "mail.progress": { account: string };
  /** An account finished a sync; `error` is null when it succeeded. */
  "mail.synced": { account: string; error: ErrorInfo | null };
  /** An account's calendars finished a sync; `error` is null when it succeeded. */
  "calendar.synced": { account: string; error: ErrorInfo | null };
  /** An account's tasks finished a sync; `error` is null when it succeeded. */
  "tasks.synced": { account: string; error: ErrorInfo | null };
  /** An account's contacts finished a sync; `error` is null when it succeeded. */
  "contacts.synced": { account: string; error: ErrorInfo | null };
  /**
   * More of an account's newsletters are known after a `mail.newsletters()` that was not
   * complete, or its server could not be asked. Since `mail.store` 1.11.
   */
  "mail.newsletters": { account: string; error: ErrorInfo | null };
  /** The user ran one of this view's commands from the palette. */
  command: { id: string };
  /** The user chose another language; already resolved against the add-on's languages. */
  language: { language: string };
  /** Another view invoked one of this view's manifest actions; the view is shown already. */
  action: { id: string; data: unknown };
  /**
   * The user picked a search result this view shows: a view providing `mail.view` gets
   * emails and since 1.14 folders, `calendar.view` events, `tasks.view` tasks and since 1.14
   * `contacts.view` contacts. The view is shown already.
   */
  show:
    | { kind: "email"; account: string; email: Email }
    | { kind: "mailbox"; account: string; mailbox: string }
    | { kind: "event"; event: CalendarEvent }
    | { kind: "task"; task: Task }
    | { kind: "contact"; contact: Contact };
  /** A window of this view's own closed through `shell.closeWindow`, handing back `data`. Since 1.2. */
  windowClosed: { data: unknown };
  /**
   * The user dropped files on this view, on a system where the app gets them and the view does
   * not: `mail.attach()` from `"drop"` attaches them. Since 1.8.
   */
  filesDropped: { count: number };
}

export interface Dockpost {
  /** The language to show, one of the manifest's `languages`. Changes come as `language` events. */
  readonly language: string;
  /** In a window this view opened with `shell.openWindow`, the data it passed; null in the main window. */
  readonly window: unknown;
  mail: {
    accounts(): Promise<Account[]>;
    mailboxes(account: string): Promise<Mailbox[]>;
    /**
     * People from the mail on this device whose name or address contains every word of `query`,
     * at most eight, those written to most often first. Since `mail.store` 1.6. Needs `mail:read`.
     * With `contacts:read` too, matching contacts come first (since `mail.store` 1.11).
     */
    people(query: string): Promise<Address[]>;
    /**
     * One page of a mailbox, newest first. With `conversations`, the one with the newest message
     * in the mailbox comes first, its messages (which share `thread`) together, newest first.
     */
    emails(page: EmailPage): Promise<Email[]>;
    /**
     * The message body, sanitized; null if the server no longer has it. `loadRemote` loads its
     * remote images this once, trusting nobody (since `mail.store` 1.1). `dark` puts it on a
     * dark page unless it has colours of its own (since `mail.store` 1.11). Needs `mail:read`.
     */
    message(ref: EmailRef, options?: { loadRemote?: boolean; dark?: boolean }): Promise<RenderedMessage | null>;
    /**
     * What the message says, sanitized, such as to quote it in an answer; null if the server no
     * longer has it. Since `mail.store` 1.4. Needs `mail:read`.
     */
    content(ref: EmailRef): Promise<MessageContent | null>;
    /**
     * Whom the message went to; null if its provider cannot tell or the server no longer has
     * it. Since `mail.store` 1.4. Needs `mail:read`.
     */
    recipients(ref: EmailRef): Promise<Recipients | null>;
    /**
     * The email's attachments; empty if it has none or its provider serves none. Since
     * `mail.store` 1.2. Needs `mail:read`.
     */
    attachments(ref: EmailRef): Promise<Attachment[]>;
    /**
     * Saves one attachment in the user's downloads folder and shows it there. Resolves to the
     * file's name, which differs from the attachment's if a file of that name was there
     * already. Since `mail.store` 1.2. Needs `mail:read`.
     */
    saveAttachment(ref: EmailRef, attachment: string): Promise<{ name: string }>;
    /**
     * Opens a copy of one attachment in the user's program for its type. Rejects unless the
     * attachment `opens`. Since `mail.store` 1.10. Needs `mail:read`.
     */
    openAttachment(ref: EmailRef, attachment: string): Promise<void>;
    /**
     * With `answers`, also what a guest answered to an invitation of the user's. Where the server
     * does not do it, that puts the answer onto the event. Since `mail.store` 1.14.
     */
    invitation(ref: EmailRef & { answers: true }): Promise<Invitation | GuestAnswer | null>;
    /**
     * The invitation to a meeting in the email; null if it has none or its provider cannot tell.
     * Since `mail.store` 1.13. Needs `mail:read`.
     */
    invitation(ref: EmailRef): Promise<Invitation | null>;
    /**
     * Does one of the invitation's `actions`. An answer goes to the organizer at once, then the
     * calendar follows. `calendarError` says why that failed; the same call again then tries only
     * the calendar. Call it when the user asks, never by itself. Since `mail.store` 1.13. Needs
     * `mail:send`.
     */
    answerInvitation(ref: EmailRef, answer: InvitationAction): Promise<{ calendarError: string | null }>;
    /**
     * The message as it was sent, with all its headers; null if the server no longer has it.
     * `complete` is false if only the first MiB is here. Show it as text, never as a page. Only
     * for accounts with `source` in their `features`. Since `mail.store` 1.12. Needs `mail:read`.
     */
    source(ref: EmailRef): Promise<{ text: string; complete: boolean } | null>;
    /**
     * Saves the whole message in the user's downloads folder, as an `.eml` file other mail apps
     * open, and shows it there. Resolves to the file's name. Only for accounts with `source` in
     * their `features`. Since `mail.store` 1.12. Needs `mail:read`.
     */
    saveMessage(ref: EmailRef): Promise<{ name: string }>;
    /**
     * Syncs one account, or all, at once; `mail.synced` events follow. Since `mail.store` 1.1.
     * Needs `mail:read`.
     */
    sync(account?: string): Promise<void>;
    /** Loads remote images in this sender's messages from now on. Needs `mail:write`. */
    allowRemoteContent(ref: EmailRef): Promise<void>;
    /** Moves an email or sets its flags, on the server and in the cache. Needs `mail:write`. */
    update(update: EmailUpdate): Promise<void>;
    /**
     * Sets flags on many emails of one account at once. The device knows of all of them right
     * away; the promise resolves once the server does. Since `mail.store` 1.10. Needs `mail:write`.
     */
    mark(marks: { account: string; emails: string[]; seen?: boolean; flagged?: boolean }): Promise<void>;
    /**
     * Moves many emails of one account at once into the mailbox `to`: out of `from`, or into the
     * trash or junk out of every mailbox. Answers as `mark` does. Since `mail.store` 1.11. Needs
     * `mail:write`.
     */
    move(params: { account: string; emails: string[]; from?: string; to: string }): Promise<void>;
    /**
     * Has emails wait in the folder with the role `snoozed`, created on first use, until `until`
     * (RFC 3339) or until someone answers; then they are back where they were, unread. Dockpost
     * has to run at that time, or they come back at its next start. For one that waits already it
     * sets a new time. Since `mail.store` 1.11. Needs `mail:write`.
     */
    snooze(params: { account: string; emails: string[]; until: string }): Promise<void>;
    /** Brings snoozed emails back now. Since `mail.store` 1.11. Needs `mail:write`. */
    unsnooze(params: { account: string; emails: string[] }): Promise<void>;
    /**
     * Who sends the user mail that can be unsubscribed from, over all accounts. Unless
     * `complete`, Dockpost asks the servers about more senders, and `mail.newsletters` events
     * say when to call again. Since `mail.store` 1.11. Needs `mail:read`.
     */
    newsletters(): Promise<{ newsletters: Newsletter[]; complete: boolean }>;
    /**
     * Removes an email for good, on the server and in the cache: nothing brings it back. To
     * delete it as people expect, move it to the trash. Since `mail.store` 1.4. Needs `mail:write`.
     */
    remove(ref: EmailRef): Promise<void>;
    /**
     * Prints an email in the system's dialog, where it can be saved as a PDF too: `title` and
     * `lines`, such as who it is from and when it came, stand above its text. With
     * `loadRemote`, its remote images are printed as well. Since `mail.store` 1.9. Needs
     * `mail:read`.
     */
    print(params: EmailRef & { title: string; lines: string[]; loadRemote?: boolean }): Promise<void>;
    /**
     * Creates a folder, inside `parent` or at the top. Only for accounts with the feature
     * `folders`, as are `updateFolder` and `removeFolder`. Since `mail.store` 1.9. Needs `mail:write`.
     */
    createFolder(params: { account: string; name: string; parent?: string | null }): Promise<{ id: string }>;
    /**
     * Renames a folder, moves it with all it holds into `parent` (null: to the top), or both.
     * Folders with a role stay as they are. Since `mail.store` 1.9. Needs `mail:write`.
     */
    updateFolder(params: { account: string; mailbox: string; name?: string; parent?: string | null }): Promise<void>;
    /**
     * Moves a folder with all it holds into the trash. One that is in the trash already goes for
     * good, so ask first; `gone` says which it was. Since `mail.store` 1.9. Needs `mail:write`.
     */
    removeFolder(params: { account: string; mailbox: string }): Promise<{ gone: boolean }>;
    /**
     * The rules by which the server sorts incoming mail, in its order: the first that fits is
     * the last. `others` says that it has rules too that cannot be shown here; they stay as they
     * are. Asks the server. Only for accounts with the feature `rules`, as are `saveRule` and
     * `removeRule`. Since `mail.store` 1.9. Needs `mail:read`.
     */
    rules(account: string): Promise<{ rules: Rule[]; others: boolean }>;
    /** Adds a rule at the end, or changes the one with its `id`. Since `mail.store` 1.9. Needs `mail:write`. */
    saveRule(params: { account: string; rule: Rule }): Promise<void>;
    /** Removes a rule. Since `mail.store` 1.9. Needs `mail:write`. */
    removeRule(params: { account: string; id: string }): Promise<void>;
    /** The drafts on this device, newest first. Needs `mail:read`. */
    drafts(account: string): Promise<Draft[]>;
    /** Keeps a draft here at once and on the server when reachable. Needs `mail:write`. */
    saveDraft(params: { account: string; draft?: string; message: OutgoingMessage }): Promise<{ id: string }>;
    /**
     * Takes over a draft that was written elsewhere, such as on another device, and resolves to
     * the draft here, with its text, recipients and files; the same one if it is open already.
     * Saving or sending that replaces the server's copy; while it has files from there, only
     * sending does. Since `mail.store` 1.8. Needs `mail:write`.
     */
    editDraft(ref: EmailRef): Promise<{ id: string }>;
    /**
     * Removes a draft here and on the server. With `keepOnServer` (since `mail.store` 1.8) only
     * here, such as after `editDraft` when the user changed nothing; it fails if the server does
     * not have the draft as it is here. Needs `mail:write`.
     */
    discardDraft(params: { account: string; draft: string; keepOnServer?: boolean }): Promise<void>;
    /**
     * Adds files to a saved draft and resolves to all its files: `"dialog"` lets the user
     * choose them, another draft hands over its own, such as when the sender changes, an
     * email (since 1.4) has its attachments copied, such as to forward them, and `File`s (since
     * 1.5) are those the user dropped on the view, `"drop"` (since 1.6) those a `filesDropped`
     * event announced. Fails with `files-unsupported` if the account cannot send files, and with `files-too-large`.
     * Since `mail.store` 1.3. Needs `mail:write`.
     */
    attach(params: { account: string; draft: string; from: "dialog" | "drop" | { account: string; draft: string } | EmailRef | File[] }): Promise<DraftFile[]>;
    /** Removes a file from a draft and resolves to the ones left. Since `mail.store` 1.3. Needs `mail:write`. */
    detach(params: { account: string; draft: string; file: number }): Promise<DraftFile[]>;
    /**
     * Sends a draft; `queued` means it waits in the outbox, such as while offline, and goes
     * out exactly once when the server is back. With `sendAt` (RFC 3339, since `mail.store`
     * 1.5) it waits there until then, such as to be undone or to be sent later; Dockpost has to
     * run at that time, or the message goes out at its next start. `id` is its entry in the
     * outbox while it waits. Needs `mail:send`.
     */
    send(params: { account: string; draft: string; sendAt?: string }): Promise<{ queued: boolean; id: number | null }>;
    outbox(account: string): Promise<QueuedMessage[]>;
    /** Sends a waiting message now: a refused one, or since 1.5 one held back. Needs `mail:send`. */
    retrySend(params: { account: string; id: number }): Promise<void>;
    /**
     * Turns a waiting message back into a draft and resolves to that draft (since 1.5): a
     * refused one, or since 1.5 one held back. Fails if it was sent meanwhile. Needs `mail:write`.
     */
    editSend(params: { account: string; id: number }): Promise<{ id: string }>;
    /**
     * Whether and how the user can leave the mailing list the message came from; null if it
     * offers no way or its provider cannot tell. Asks only the user's own server. Since
     * `mail.store` 1.5. Needs `mail:read`.
     */
    canUnsubscribe(ref: EmailRef): Promise<UnsubscribeWay | null>;
    /**
     * Leaves the mailing list. It tells the sender that the address is read, so ask first.
     * `one-click` is done when this resolves, `web` opens the page in the browser, and for
     * `mail` it resolves to the message for the user to send. Since `mail.store` 1.5. Needs
     * `mail:send`.
     */
    unsubscribe(ref: EmailRef): Promise<OutgoingMessage | null>;
  };
  /** Calendars of every account that uses them; events within about a year around today. */
  calendar: {
    /** Needs `calendar:read`. */
    calendars(): Promise<Calendar[]>;
    /** The occurrences overlapping `from` to `to` (RFC 3339, at most 62 days). Needs `calendar:read`. */
    events(range: { from: string; to: string }): Promise<CalendarEvent[]>;
    /**
     * Needs `calendar:write`, as do update and remove. All three write to the guests of an event the
     * user organizes, or have the server do it, if it changes for them.
     */
    create(params: { account: string; event: EventDetails }): Promise<{ id: string }>;
    update(params: { account: string; id: string; event: EventDetails; scope?: Scope }): Promise<void>;
    remove(params: { account: string; id: string; scope?: Scope }): Promise<void>;
  };
  /** Task lists and tasks of every account that uses them. */
  tasks: {
    /** Needs `tasks:read`. */
    lists(): Promise<TaskList[]>;
    /** Open tasks, by due day; with `includeDone`, finished ones after them. Needs `tasks:read`. */
    tasks(query?: { includeDone?: boolean }): Promise<Task[]>;
    /** Needs `tasks:write`, as do update and remove. */
    create(params: { account: string; task: TaskDetails }): Promise<{ id: string }>;
    update(params: { account: string; id: string; task: TaskDetails }): Promise<void>;
    remove(params: { account: string; id: string }): Promise<void>;
  };
  /** Address books and contacts of every account that uses them. Since 1.14. */
  contacts: {
    /** Needs `contacts:read`. */
    books(): Promise<AddressBook[]>;
    /** All contacts, by name. Needs `contacts:read`. */
    contacts(): Promise<Contact[]>;
    /** Needs `contacts:write`, as do update and remove. */
    create(params: { account: string; book: string; contact: ContactDetails }): Promise<{ id: string }>;
    /** Changes the fields that `contact` names and no other. */
    update(params: { account: string; id: string; contact: ContactDetails }): Promise<void>;
    remove(params: { account: string; id: string }): Promise<void>;
  };
  /** Settings of this add-on's own, kept by the core; no other add-on sees them. */
  storage: {
    /** The JSON value under `key`, or null. */
    get<T = unknown>(key: string): Promise<T | null>;
    /** Keeps `value` under `key`; null removes it. At most 1000 keys and 1 MiB in all. */
    set(key: string, value: unknown): Promise<void>;
  };
  shell: {
    /** Replaces this view's entries in the command palette; runs arrive as `command` events. */
    commands(commands: Command[]): Promise<void>;
    /** Opens a window of its own showing this view, which finds `data` in `window` there. At most 16 KiB of JSON. */
    openWindow(title: string, data: unknown): Promise<void>;
    /**
     * In a window of its own: closes it, and this view in the main window gets a
     * `windowClosed` event with `data`. At most 16 KiB of JSON. Since 1.2.
     */
    closeWindow(data?: unknown): Promise<void>;
    /** A number on this view's icon in the rail, such as unread messages; 0 or null removes it. Since 1.2. */
    badge(count: number | null): Promise<void>;
  };
  /** What other views offer to do with data; nothing here imports another add-on. */
  actions: {
    /** Actions of other views that take `kind`. */
    list(kind: keyof ActionData): Promise<Action[]>;
    /** Shows the target view and hands it the data, as an `action` event. */
    invoke<K extends keyof ActionData>(action: Pick<Action, "addon" | "id">, data: ActionData[K]): Promise<void>;
  };
  on<E extends keyof Events>(name: E, listener: (data: Events[E]) => void): () => void;
}

/**
 * Turns off the webview's own context menu (Back, Reload, …), which means nothing in an app.
 * Text fields and selected text keep it, for copy and paste. A view's own `contextmenu`
 * handler still runs and shows its own menu.
 */
export function quietContextMenu(win: Window = window): void {
  win.addEventListener("contextmenu", (event) => {
    const target = event.target as Element | null;
    if (target?.closest?.("input, textarea, [contenteditable]") || win.getSelection()?.toString()) return;
    event.preventDefault();
  });
}

/** Something inside the view is being dragged, such as a link in a text. */
let draggingOwn = false;

/**
 * Whether a drag brings files from outside the view. Some file managers on Linux offer only a
 * list of addresses, which looks like a link from a browser. Since 1.8.
 */
export function bringsFiles(event: DragEvent): boolean {
  const types = event.dataTransfer?.types ?? [];
  return !draggingOwn && (types.includes("Files") || types.includes("text/uri-list"));
}

/**
 * Files dropped where nothing takes them do nothing: the webview would open them in place of
 * the view. A `dragover` handler that calls `preventDefault()` takes them.
 */
export function refuseStrayFiles(win: Window = window): void {
  win.addEventListener("dragstart", () => (draggingOwn = true), true);
  // A new drag from outside begins with the button pressed there, so any press or move here ends the old one.
  for (const name of ["dragend", "pointerdown", "pointermove"]) win.addEventListener(name, () => (draggingOwn = false), true);
  for (const name of ["dragover", "drop"] as const) {
    win.addEventListener(name, (event) => {
      if (event.defaultPrevented || !event.dataTransfer || !bringsFiles(event)) return;
      event.preventDefault();
      event.dataTransfer.dropEffect = "none";
    });
  }
}

/** What the core takes in one message; a larger file is not even read. */
const MAX_FILES_MB = 50;

/** The file's content as base64, the only way for it through JSON. */
function base64(file: File): Promise<string> {
  if (file.size > MAX_FILES_MB * 1_000_000) {
    const message = `a message holds at most ${MAX_FILES_MB} MB of files`;
    return Promise.reject(new DockpostError({ code: "files-too-large", message, values: { limit: String(MAX_FILES_MB) } }));
  }
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve((reader.result as string).split(",")[1] ?? "");
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

/** Announces this view to the shell, waits for it to connect, then returns the client. */
export function connect(win: Window = window): Promise<Dockpost> {
  quietContextMenu(win);
  refuseStrayFiles(win);
  return new Promise((resolve) => {
    const onMessage = (event: MessageEvent) => {
      const port = event.ports[0];
      if (event.source !== win.parent || !isConnect(event.data) || !port) return;
      win.removeEventListener("message", onMessage);
      const dockpost = client(port, win.document.documentElement, event.data.language, event.data.window);
      if (import.meta.env?.VITE_MEASURE) {
        // The bare MessagePort hop, away from start-up: calls only the shell answers.
        setTimeout(async () => {
          for (let i = 0; i < 30; i++) await dockpost.actions.list("email");
        }, 5000 + Math.random() * 5000);
      }
      win.addEventListener("keydown", (key) => {
        const call = shellKey(key);
        if (!call) return;
        const send = () => port.postMessage({ id: 0, ...call } satisfies Request);
        if (key.ctrlKey || key.metaKey) {
          key.preventDefault();
          send();
          // The view may use the plain keys itself; its own listeners run after this one.
        } else setTimeout(() => key.defaultPrevented || send());
      });
      resolve(dockpost);
    };
    win.addEventListener("message", onMessage);
    const ready: ReadyMessage = { type: "dockpost:ready", protocol: PROTOCOL };
    // The shell's origin differs from the view's opaque one, so "*" is the only target.
    win.parent.postMessage(ready, "*");
  });
}

/** A client over an already connected port; `root` receives the design tokens. */
export function client(port: MessagePort, root?: HTMLElement, language = "en", window: unknown = null): Dockpost {
  let next = 1;
  const pending = new Map<number, { resolve(v: unknown): void; reject(e: Error): void }>();
  const listeners = new Map<string, Set<(data: unknown) => void>>();

  if (root) root.lang = language;
  port.onmessage = (event: MessageEvent<ShellMessage>) => {
    const message = event.data;
    switch (message.kind) {
      case "result":
        pending.get(message.id)?.resolve(message.result);
        pending.delete(message.id);
        break;
      case "error":
        pending.get(message.id)?.reject(new DockpostError(message.error));
        pending.delete(message.id);
        break;
      case "event":
        if (message.name === "language") {
          language = (message.data as { language: string }).language;
          if (root) root.lang = language;
        }
        listeners.get(message.name)?.forEach((listener) => listener(message.data));
        break;
      case "tokens":
        if (root) {
          for (const [name, value] of Object.entries(message.tokens)) {
            root.style.setProperty(name, value);
          }
          root.style.colorScheme = message.scheme;
        }
        break;
    }
  };

  function call<R>(method: string, params: unknown = null): Promise<R> {
    const id = next++;
    const sent = performance.now();
    return new Promise<R>((resolve, reject) => {
      pending.set(id, { resolve: (v) => resolve(v as R), reject });
      // A JSON copy: the shell forwards JSON anyway, and reactive proxies (Svelte's $state) cannot be cloned.
      port.postMessage({ id, method, params: JSON.parse(JSON.stringify(params ?? null)) } satisfies Request);
    }).finally(() => {
      // Only in builds made with VITE_MEASURE=1, for docs/decisions/0006; removed otherwise.
      if (import.meta.env?.VITE_MEASURE && method !== "shell.measure") {
        void call("shell.measure", { id, ms: performance.now() - sent }).catch(() => {});
      }
    });
  }

  return {
    get language() {
      return language;
    },
    window,
    mail: {
      accounts: () => call("mail.accounts"),
      mailboxes: (account) => call("mail.mailboxes", { account }),
      people: (query) => call("mail.people", { query }),
      emails: (page) => call("mail.emails", page),
      message: (ref, options) => call("mail.message", { ...ref, ...options }),
      content: (ref) => call("mail.content", ref),
      recipients: (ref) => call("mail.recipients", ref),
      attachments: (ref) => call("mail.attachments", ref),
      saveAttachment: (ref, attachment) => call("mail.saveAttachment", { ...ref, attachment }),
      openAttachment: (ref, attachment) => call("mail.openAttachment", { ...ref, attachment }),
      invitation: (ref: EmailRef) => call<any>("mail.invitation", ref),
      answerInvitation: (ref, answer) => call("mail.answerInvitation", { ...ref, answer }),
      source: (ref) => call("mail.source", ref),
      saveMessage: (ref) => call("mail.saveMessage", ref),
      sync: (account) => call("mail.sync", account ? { account } : {}),
      allowRemoteContent: (ref) => call("mail.allowRemoteContent", ref),
      update: (update) => call("mail.update", update),
      mark: (marks) => call("mail.mark", { ...marks }),
      move: (params) => call("mail.move", params),
      snooze: (params) => call("mail.snooze", params),
      unsnooze: (params) => call("mail.unsnooze", params),
      newsletters: () => call("mail.newsletters"),
      remove: (ref) => call("mail.remove", ref),
      drafts: (account) => call("mail.drafts", { account }),
      saveDraft: (params) => call("mail.saveDraft", params),
      editDraft: (ref) => call("mail.editDraft", ref),
      discardDraft: (params) => call("mail.discardDraft", params),
      attach: async ({ from, ...draft }) => {
        if (!Array.isArray(from)) return call("mail.attach", { ...draft, from });
        let files: DraftFile[] = [];
        for (const file of from) {
          files = await call("mail.attach", { ...draft, from: { name: file.name, content: await base64(file) } });
        }
        return files;
      },
      detach: (params) => call("mail.detach", params),
      print: (params) => call("mail.print", params),
      createFolder: (params) => call("mail.createFolder", params),
      updateFolder: (params) => call("mail.updateFolder", params),
      removeFolder: (params) => call("mail.removeFolder", params),
      rules: (account) => call("mail.rules", { account }),
      saveRule: (params) => call("mail.saveRule", params),
      removeRule: (params) => call("mail.removeRule", params),
      send: (params) => call("mail.send", params),
      outbox: (account) => call("mail.outbox", { account }),
      retrySend: (params) => call("mail.retrySend", params),
      editSend: (params) => call("mail.editSend", params),
      canUnsubscribe: (ref) => call("mail.canUnsubscribe", ref),
      unsubscribe: async (ref) => (await call<{ message?: OutgoingMessage }>("mail.unsubscribe", ref)).message ?? null,
    },
    calendar: {
      calendars: () => call("calendar.calendars"),
      events: (range) => call("calendar.events", range),
      create: (params) => call("calendar.create", params),
      update: (params) => call("calendar.update", params),
      remove: (params) => call("calendar.remove", params),
    },
    tasks: {
      lists: () => call("tasks.lists"),
      tasks: (query) => call("tasks.tasks", query ?? {}),
      create: (params) => call("tasks.create", params),
      update: (params) => call("tasks.update", params),
      remove: (params) => call("tasks.remove", params),
    },
    contacts: {
      books: () => call("contacts.books"),
      contacts: () => call("contacts.contacts"),
      create: (params) => call("contacts.create", params),
      update: (params) => call("contacts.update", params),
      remove: (params) => call("contacts.remove", params),
    },
    storage: {
      get: (key) => call("storage.get", { key }),
      set: (key, value) => call("storage.set", { key, value: value ?? null }),
    },
    shell: {
      commands: (commands) => call("shell.commands", commands),
      openWindow: (title, data) => call("shell.openWindow", { title, data }),
      closeWindow: (data) => call("shell.closeWindow", { data: data ?? null }),
      badge: (count) => call("shell.badge", { count }),
    },
    actions: {
      list: (kind) => call("actions.list", { kind }),
      invoke: (action, data) => call("actions.invoke", { addon: action.addon, id: action.id, data }),
    },
    on(name, listener) {
      const set = listeners.get(name) ?? new Set();
      listeners.set(name, set);
      const wrapped = listener as (data: unknown) => void;
      set.add(wrapped);
      return () => set.delete(wrapped);
    },
  };
}
