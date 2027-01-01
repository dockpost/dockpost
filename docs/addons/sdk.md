# `@dockpost/sdk` reference

Every call and event a view has. The types named here are exported by the package,
whose source ([`packages/sdk/src/index.ts`](../../packages/sdk/src/index.ts)) carries
their fields and comments. Times are RFC 3339 strings, days are `YYYY-MM-DD`.

A test (`packages/sdk/src/reference.test.ts`) fails when a call or event is missing here,
or when this page names one the SDK does not have.

Every call returns a promise. A refused call rejects with a `DockpostError`, which has
`code`, `values` and an English `message`. The codes a view is most likely to meet:

| Code | Meaning |
|---|---|
| `not-permitted` | The manifest lacks the call's permission. |
| `invalid-params` | The parameters do not have the expected shape. |
| `unknown-account` | No such account, or it was removed. |
| `unreachable`, `network` | The server could not be reached; the call may succeed later. |
| `unauthorized` | The server rejected the account's sign-in; the user signs in again. |
| `shell` | The shell refused the call itself, such as an action that does not exist. |

## Starting

### connect()

`connect(win = window): Promise<Dockpost>`. Announces the view to the shell and
resolves with the client once the shell connects. Call it once, at start.

It also turns off the webview's own context menu (Back, Reload, …) in the view,
except on text fields and selected text. To offer a menu of your own, handle
`contextmenu` and draw it.

Files dropped on the view do nothing (since 1.7), where the webview would open them. To take
them, call `preventDefault()` in a `dragover` handler when
[`bringsFiles(event)`](#bringsfiles) says so, and handle both ways they arrive: on Windows and
macOS a `drop` event has them in `dataTransfer.files`, on Linux a
[`filesDropped`](#filesdropped) event says that the core has them.

### language

`dockpost.language: string`. The language to show, one of the manifest's `languages`.
A `language` event says when it changes.

### window

`dockpost.window: unknown`. In a window the view opened with `shell.openWindow()`, the
data it passed; `null` in the main window.

## mail

Mail of every account that offers it. Each call needs the permission shown.

### mail.accounts()

`(): Promise<Account[]>` · `mail:read`. The accounts with mail: `id`, `name`,
`server` and `firstSync`, and since `mail.store` 1.6 `senderName` and `signature`, which the
user sets in Dockpost and which are empty until then. Dockpost puts the name on messages
itself; the signature is plain text for the view to put below a message. `features` (since 1.9)
names what the account can do beyond that: `folders`, `rules` and, since 1.12, `source`.

### mail.mailboxes()

`(account: string): Promise<Mailbox[]>` · `mail:read`. An account's folders with their
`role` (`inbox`, `archive`, `drafts`, `sent`, `junk`, `trash` or null), counts and order. Since
`mail.store` 1.11 the folder that [`mail.snooze()`](#mailsnooze) uses has the role `snoozed`.

### mail.people()

`(query: string): Promise<Address[]>` · `mail:read`. Since `mail.store` 1.6. People from the
mail on this device whose name or address contains every word of `query`, such as to complete
an address while the user types it: at most eight, those the user wrote to most often first.
An add-on that also has `contacts:read` gets matching contacts before them (since 1.11).

### mail.emails()

`(page: EmailPage): Promise<Email[]>` · `mail:read`. One page of a mailbox, newest first:
`{ account, mailbox, offset?, limit?, conversations? }`.

With `conversations: true` (since `mail.store` 1.7), `offset` and `limit` count the
conversations with a message in the mailbox, the one with the newest message there first.
The answer is still a flat list: a conversation's messages share their `thread` and come
together, newest first, including those from other mailboxes, such as the user's own answers.
`mailboxes` tells where each is. Drafts and messages in the trash or junk are left out,
unless they are in the mailbox itself.

### mail.message()

`(ref: EmailRef, options?: { loadRemote? }): Promise<RenderedMessage | null>` ·
`mail:read`. The message rendered and sanitized. Load its `url` into an iframe with
`sandbox=""`. `remoteBlocked` says that remote images were left out. Null if the server
no longer has the message. `loadRemote: true` loads its remote images this once, without
trusting the sender (since `mail.store` 1.1). `dark: true` puts it on a dark page (since 1.11),
for a view that shows the dark theme; a message that sets colours of its own stays on a white one,
since nobody can tell whether it would still be readable.

### mail.content()

`(ref: EmailRef): Promise<MessageContent | null>` · `mail:read`. Since `mail.store` 1.4.
What the message says, `{ html, text }`, either of them null if it has none. The HTML keeps
formatting, lists, quotes and links only, so it can go into an editor, such as to quote it.
To show a message, use `mail.message()`. Null if the server no longer has the message.

### mail.recipients()

`(ref: EmailRef): Promise<Recipients | null>` · `mail:read`. Since `mail.store` 1.4. Whom
the message went to: `{ to, cc, bcc, replyTo }`. `replyTo` is where the sender wants
answers; if it is empty, answer the sender. Null if its provider cannot tell, in which case
`Email.to` is all there is, or if the server no longer has the message.

### mail.attachments()

`(ref: EmailRef): Promise<Attachment[]>` · `mail:read`. Since `mail.store` 1.2. The
email's attachments, each `{ id, name, type, size, embedded, opens }`: `name` is the file name the sender
gave, or null; `type` a media type such as `application/pdf`; `size` in bytes. `embedded`
(since 1.8) marks an image that the message shows in its text, which a list of attachments can
leave out. `opens` (since 1.10) says whether `mail.openAttachment()` takes it. Empty if the email has none or its provider serves no attachments.

### mail.saveAttachment()

`(ref: EmailRef, attachment: string): Promise<{ name }>` · `mail:read`. Since
`mail.store` 1.2. Saves the attachment with that `id` in the user's downloads folder and
shows it in the file manager. Resolves to the saved file's name: a file of the same
name is never replaced, so it can differ from the attachment's. The view never learns
where the folder is.

### mail.openAttachment()

`(ref: EmailRef, attachment: string): Promise<void>` · `mail:read`. Since `mail.store` 1.10.
Opens a read-only copy of the attachment in the user's program for its type, without
saving it to the downloads folder. Only for an attachment that `opens`: text, images, PDFs,
documents, sound and video. All others, such as programs, scripts and web pages, reject
with `not-permitted` and can only be saved. Call it when the user asks, never by itself.

### mail.invitation()

`(ref: EmailRef): Promise<Invitation | null>` · `mail:read`. Since `mail.store` 1.13. The meeting a
message invites to ([ADR 31](../decisions/0031-invitations-are-answered-in-the-message-and-only-on-a-click.md)):
`title`, `location`, `organizer`, `start`, `end`, `allDay` and `recurrence`. `kind` is `request`, `event`
(nothing to answer, such as a ticket) or `cancelled`, and `state` is `new`, `changed` or `outdated`.
`answer` is what the user answered last, `inCalendar` whether it is in their calendar, and `busy`
whether something else is there at that time. `actions` lists what they can do now: show a button for
each. Null if the message has no invitation or the account's provider cannot tell. If the `organizer`
is not who sent the message, show their address, as that is where the answer goes.

With `answers: true` next to the email (since `mail.store` 1.14), a guest's answer to an invitation of
the user's comes as a `GuestAnswer`: `kind` is `answer`, `guest` who answered, `answer` what, and `state`
whether that is `noted` on the event, `outdated`, `doubtful` because someone else sent it, or `unknown`.

### mail.answerInvitation()

`(ref: EmailRef, answer): Promise<{ calendarError }>` · `mail:send`. Since `mail.store` 1.13. Does one of
the invitation's `actions`: `accepted`, `tentative` and `declined` tell the organizer and change the
calendar, `added` and `removed` change the calendar only. Any other rejects with `invalid-params`.
If only the calendar failed, `calendarError` says why, and the same call again tries the calendar
alone. Call it when the user asks, never by itself.

### mail.source()

`(ref: EmailRef): Promise<{ text, complete } | null>` · `mail:read`. Since `mail.store` 1.12.
The message as it was sent, with all its headers, for whoever wants to know where it came from.
`complete` is false if `text` is only its first MiB. Show it as text, never as a page. Null if the
server no longer has it. Only for accounts with `source` in their `features`; others reject with
`unsupported`.

### mail.saveMessage()

`(ref: EmailRef): Promise<{ name }>` · `mail:read`. Since `mail.store` 1.12. Saves the whole
message in the user's downloads folder, as an `.eml` file that other mail apps open, and shows it
in the file manager. Resolves to the file's name. Only for accounts with `source` in their
`features`.

### mail.sync()

`(account?: string): Promise<void>` · `mail:read`. Since `mail.store` 1.1. Syncs one
account, or every account with mail, at once instead of waiting for the server's next
change. Resolves when the sync has started; `mail.synced` events follow.

### mail.allowRemoteContent()

`(ref: EmailRef): Promise<void>` · `mail:write`. Loads remote images in messages from
this email's sender from now on.

### mail.update()

`(update: EmailUpdate): Promise<void>` · `mail:write`. Moves an email or sets its flags,
on the server and in the cache. `mailboxes` replaces the set, so moving to the archive
is the current set without the source, plus the archive.

### mail.mark()

`({ account, emails, seen?, flagged? }): Promise<void>` · `mail:write`. Since `mail.store` 1.10.
Sets flags on many emails of one account, given by ID. The device knows of all of them at once,
so `mail.emails()` and `mail.mailboxes()` answer accordingly while the server is still being
told. Resolves when that is done, or at once when offline. Rejects if the server refused any;
those have their old flags again.

### mail.move()

`({ account, emails, from?, to }): Promise<void>` · `mail:write`. Since `mail.store` 1.11. Moves many
emails of one account at once into the mailbox `to` and out of `from`; they keep the other
mailboxes they are in, except when they go into the trash or junk. It answers as `mail.mark()` does:
the device knows at once, and what the server refuses is back where it was.

### mail.snooze()

`({ account, emails, until }): Promise<void>` · `mail:write`. Since `mail.store` 1.11. Moves emails
into the folder with the role `snoozed`, which it creates on first use, until `until` (RFC 3339) or
until someone answers in their conversation. Then they are back where they were, unread and at
the top, and Dockpost notifies the user. It has to run at that time; otherwise they come
back at its next start, so tell the user that. An email that waits already gets the new time.
`Email.snoozedUntil` says until when one waits, or when it came back. A message snoozed on another
device has no time here
([ADR 26](../decisions/0026-snoozed-messages-wait-in-a-folder-the-device-knows-the-time.md)).

### mail.unsnooze()

`({ account, emails }): Promise<void>` · `mail:write`. Since `mail.store` 1.11. Brings snoozed emails
back now, as they are.

### mail.newsletters()

`(): Promise<{ newsletters, complete }>` · `mail:read`. Since `mail.store` 1.11. The senders of the
last year's mail whose newest message can be unsubscribed from, over all accounts, each
`{ account, address, name, count, last, email }`. The first call knows few of them: unless
`complete`, Dockpost asks the servers in the background, and
[`mail.newsletters`](#mailnewsletters-1) events say when to call again. After an event with an
`error`, call again only when the user asks to. To leave one, pass its `email` to
[`mail.canUnsubscribe()`](#mailcanunsubscribe) and `mail.unsubscribe()`.

### mail.remove()

`(ref: EmailRef): Promise<void>` · `mail:write`. Since `mail.store` 1.4. Removes an email
for good, on the server and in the cache. Nothing brings it back, so ask first. What people
call deleting is `mail.update()` into the mailbox with the role `trash`.

### mail.print()

`({ account, email, title, lines, loadRemote? }): Promise<void>` · `mail:read`. Since
`mail.store` 1.9. Opens the email in a window of its own and the system's print dialog, where it
can be saved as a PDF too. `title` and `lines` are plain text that stands above it, such as the
subject, the people and the date in the user's language. Remote images are printed if the sender
is trusted, or with `loadRemote`.

### mail.createFolder()

`({ account, name, parent? }): Promise<{ id }>` · `mail:write`. Since `mail.store` 1.9. Creates a
folder inside `parent` or at the top. This and the two calls below change the server at once and
fail without a connection. An account without `folders` in its `features` refuses them with
`unsupported`.

### mail.updateFolder()

`({ account, mailbox, name?, parent? }): Promise<void>` · `mail:write`. Since `mail.store` 1.9.
Renames a folder, moves it with all it holds into `parent`, or both. `parent: null` moves it to the
top; without `parent` it stays where it is. Folders with a `role` stay as they are. A folder can
have another `id` after it moved: read `mail.mailboxes()` again after the next `mail.synced`.

### mail.removeFolder()

`({ account, mailbox }): Promise<{ gone }>` · `mail:write`. Since `mail.store` 1.9. Moves a folder
with all it holds into the trash. One that is somewhere in the trash already goes for good, with
its emails and folders: ask first. `gone` says which it was.

### mail.rules()

`(account: string): Promise<{ rules, others }>` · `mail:read`. Since `mail.store` 1.9. The rules by
which the server sorts incoming mail, also while Dockpost is not running, each
`{ id, enabled, from, to, subject, moveTo, markSeen }`. A rule fits an email that contains one text
of each list that is not empty; `to` includes `Cc`. The first rule that fits is the last. `others`
says that the server has rules too that cannot be shown this way, such as from another program;
they stay as they are. Only for accounts with `rules` in their `features`. It asks the server, so
it fails without a connection.

### mail.saveRule()

`({ account, rule }): Promise<void>` · `mail:write`. Since `mail.store` 1.9. Changes the rule with
that `id`, or adds one without an `id` at the end. A rule needs a text to look for, and `moveTo` or
`markSeen`. It works on what arrives from then on.

### mail.removeRule()

`({ account, id }): Promise<void>` · `mail:write`. Since `mail.store` 1.9. Removes a rule.

### mail.drafts()

`(account: string): Promise<Draft[]>` · `mail:read`. Drafts on this device, newest first.
Each lists its `files` (since `mail.store` 1.3).

### mail.saveDraft()

`({ account, draft?, message }): Promise<{ id }>` · `mail:write`. Keeps a draft on this
device at once and saves it to the server when reachable. Pass `draft` to update one.
`message.html` (since `mail.store` 1.1) is the formatted body, with `message.text` as its
plain-text alternative; the core keeps only formatting, lists, quotes and links of it.

### mail.editDraft()

`(ref: EmailRef): Promise<{ id }>` · `mail:write`. Since `mail.store` 1.8. Takes over a draft
from the server that was written elsewhere, such as on another device, with its text,
recipients and files, and resolves to the draft here, to be read from `mail.drafts()`. If that
email is a draft here already, it is that one. Saving or sending the draft replaces the
server's copy. One that has files from the server stays on this device until it is sent, since
drafts are saved without their files. Fails with `invalid-params` if the email is no draft or
is gone.

### mail.discardDraft()

`({ account, draft, keepOnServer? }): Promise<void>` · `mail:write`. Removes a draft here and
on the server. With `keepOnServer` (since `mail.store` 1.8) it goes only from this device, such
as after `mail.editDraft()` when the user changed nothing; that fails with `invalid-params` if
the server does not have the draft as it is here.

### mail.attach()

`({ account, draft, from }): Promise<DraftFile[]>` · `mail:write`. Since `mail.store` 1.3.
Adds files to a saved draft and resolves to all its files, each `{ id, name, type, size }`.
`from: "dialog"` lets the user choose them; nothing changes if they cancel.
`from: { account, draft }` takes over another draft's files, for when the user switches
the sender: do it before discarding that draft. `from: { account, email }` (since 1.4) copies
an email's attachments, for forwarding it. `from: File[]` (since 1.5) attaches what the
user dropped on the view, from a `drop` event's `dataTransfer.files`; `from: "drop"` (since
1.6) attaches those a [`filesDropped`](#filesdropped) event announced. With the other sources
the view never learns a file's path or content. Fails with `files-unsupported` if the account's provider cannot send files, and
with `files-too-large` above 50 MB a message. Files are uploaded when the message is sent:
a draft's copy on the server has none, so tell the user that they stay on this device.

### mail.detach()

`({ account, draft, file }): Promise<DraftFile[]>` · `mail:write`. Since `mail.store` 1.3.
Removes the file with that `id` from a draft and resolves to the ones left.

### mail.send()

`({ account, draft, sendAt? }): Promise<{ queued, id }>` · `mail:send`. Sends a saved
draft. `queued` means it waits in the outbox as the entry `id`, for example while offline;
it goes out exactly once when the server is back.

With `sendAt` (RFC 3339, since `mail.store` 1.5) the message waits in the outbox until
then. A few seconds give the user time for an undo: quitting Dockpost sends what is due
within 15 seconds. Anything later goes out at its time if Dockpost is running, otherwise at
the next start, so tell the user that. `mail.synced` follows when it went out.

### mail.outbox()

`(account: string): Promise<QueuedMessage[]>` · `mail:read`. Messages waiting to be
sent. A `failed` one was refused and waits for the user. `sendAt` (since `mail.store` 1.5)
says when one held back goes out, and `remoteId` names the server's copy of its draft, which
stays among the emails until then.

### mail.retrySend()

`({ account, id }): Promise<void>` · `mail:send`. Tries a refused message again, or since
`mail.store` 1.5 sends one held back now.

### mail.editSend()

`({ account, id }): Promise<{ id }>` · `mail:write`. Turns a refused message back into a
draft, or since `mail.store` 1.5 one held back, and resolves to the draft. Fails with
`invalid-params` if the message was sent meanwhile.

### mail.canUnsubscribe()

`(ref: EmailRef): Promise<UnsubscribeWay | null>` · `mail:read`. Since `mail.store` 1.5.
Whether the message offers to leave the mailing list it came from, `{ how, target }`. `how`
is `one-click` (RFC 8058), `web` for a page or `mail` for a message; `target` is the host or
address it tells. It asks the user's own server only, never the sender. Null if the message
offers no way or its provider cannot tell.

### mail.unsubscribe()

`(ref: EmailRef): Promise<OutgoingMessage | null>` · `mail:send`. Since `mail.store` 1.5.
Leaves the mailing list. It tells the sender that the address is read, so ask first.
`one-click` is done when it resolves, `web` opens the page in the browser, and `mail`
resolves to the message for the user to check and send.

## calendar

Calendars of every account that offers them. Events reach about a year around today
([ADR 5](../decisions/0005-calendar-events-sync-as-occurrences-in-a-window.md)); recurring events arrive as their occurrences.

### calendar.calendars()

`(): Promise<Calendar[]>` · `calendar:read`. With `color`, `isDefault`, `readOnly` and, since
`calendar.store` 1.1, `reminders`: whether its events can have them. So does `guests` since 1.2.

### calendar.events()

`({ from, to }): Promise<CalendarEvent[]>` · `calendar:read`. The occurrences
overlapping the range, at most 62 days. Timed events have instants, all-day events have
days; `end` is not included. `series` links an occurrence to its series. `reminders` (since
`calendar.store` 1.1) says how many minutes before the start Dockpost reminds the user.
Since 1.2, `organizer` and `guests` say who takes part, each guest with a `response`. `isOrganizer` is false
for a meeting of someone else: offer no changes to it but its reminders, and removing it.

### calendar.create()

`({ account, event: EventDetails }): Promise<{ id }>` · `calendar:write`. With
`recurrence` for a series. `reminders` (since `calendar.store` 1.1) needs a calendar that has them;
left out, a new event gets the server's defaults and a changed one keeps its own.
`guests` (since 1.2) needs a calendar that has them and `calendar:invite`. It names everyone to invite and
sends the invitations, so tell the user before ([ADR 32](../decisions/0032-the-server-invites-guests-and-dockpost-only-where-it-does-not.md)).

### calendar.update()

`({ account, id, event: EventDetails, scope? }): Promise<void>` · `calendar:write`.
`scope` is `occurrence` (the default) or `series`. Guests hear of it if the event changes for them. Left
out, `guests` stay; otherwise new ones are invited and missing ones told. A series has the same ones each time.

### calendar.remove()

`({ account, id, scope? }): Promise<void>` · `calendar:write`.

## tasks

Task lists and tasks of every account that offers them.

### tasks.lists()

`(): Promise<TaskList[]>` · `tasks:read`.

### tasks.tasks()

`(query?: { includeDone? }): Promise<Task[]>` · `tasks:read`. Open tasks by due day; with
`includeDone`, the finished ones after them.

### tasks.create()

`({ account, task: TaskDetails }): Promise<{ id }>` · `tasks:write`. `task.list` names
the list. Pass the user's `timeZone` for servers that keep a due day as a moment.

### tasks.update()

`({ account, id, task: TaskDetails }): Promise<void>` · `tasks:write`. A task stays in
its list.

### tasks.remove()

`({ account, id }): Promise<void>` · `tasks:write`.

## contacts

Since 1.14, with the contract `contacts.store`. Address books and contacts of every account that
offers them ([ADR 25](../decisions/0025-contacts-are-a-contract-of-their-own.md)).

### contacts.books()

`(): Promise<AddressBook[]>` · `contacts:read`. With `isDefault` and `readOnly`.

### contacts.contacts()

`(): Promise<Contact[]>` · `contacts:read`. All of them, by name. `more` says that the server knows
something Dockpost does not show, such as a photo; changing the contact leaves it alone.

### contacts.create()

`({ account, book, contact: ContactDetails }): Promise<{ id }>` · `contacts:write`. It needs a name, a
company or an email address. Without `name`, the full name comes from `given` and `surname`.

### contacts.update()

`({ account, id, contact: ContactDetails }): Promise<void>` · `contacts:write`. Changes only the
fields that `contact` names. A list such as `emails` replaces the old one: keep the `id` of the
entries that stay, so that what the server knows about them stays too.

### contacts.remove()

`({ account, id }): Promise<void>` · `contacts:write`. Nothing brings it back, so ask first.

## storage

This add-on's own settings, kept by the core and seen by no other add-on. No
permission needed.

### storage.get()

`<T>(key: string): Promise<T | null>`. The JSON value under `key`, or null.

### storage.set()

`(key: string, value: unknown): Promise<void>`. Null removes the key. At most 1000 keys
and 1 MiB in all.

## shell

### shell.commands()

`(commands: Command[]): Promise<void>`. Replaces this view's entries in the command
palette: `{ id, title, shortcut? }`, at most 50. A run arrives as a `command` event;
`shortcut` is only shown.

### shell.openWindow()

`(title: string, data: unknown): Promise<void>`. Opens a window of its own that shows
this view, titled `title`. The view loads there as usual and finds `data` in
`dockpost.window`, so it can show only what the window is for, such as one message.
`data` is JSON of at most 16 KiB; pass a reference and load the rest. A view can open
windows only of itself, and at most 20 are open at once.

### shell.closeWindow()

`(data?: unknown): Promise<void>`. Since 1.2. In a window opened with
`shell.openWindow`: closes it, and this view in the main window gets a
[`windowClosed`](#windowclosed) event with `data`, such as a draft to go on with
there. `data` is JSON of at most 16 KiB. In the main window it fails.

### shell.badge()

`(count: number | null): Promise<void>`. Since 1.2. Shows `count` on this view's icon in
the rail, such as the unread messages in an inbox; 0 or `null` removes it. The app's
icon shows the sum of all views' counts where the system supports it (macOS and Linux).
Only the main window's view sets it.

## actions

What other views offer to do with data. See
[Actions between views](README.md#actions-between-views).

### actions.list()

`(kind: "email" | "address" | "date"): Promise<Action[]>`. Actions of other views that take `kind`, titled in
the user's language: `{ addon, id, title }`.

### actions.invoke()

`(action: { addon, id }, data): Promise<void>`. Shows the target view and hands it the data,
an `EmailData`, since 1.14 an `Address` or since 1.17 a `DateData`, as an `action` event. The data must have the kind's fields and stay
under 64 KiB as JSON.

## Events

`dockpost.on(name, listener)` subscribes and returns a function that unsubscribes.

### mail.progress

`{ account }`. Since `mail.store` 1.4. Some of an account's mail arrived and more is
coming, as in its first sync (`firstSync` in `Account`). Load again.

### mail.synced

`{ account, error }`. An account's mail finished a sync; `error` is null when it
succeeded. Load again.

### calendar.synced

`{ account, error }`. The same for calendars.

### tasks.synced

`{ account, error }`. The same for tasks.

### contacts.synced

`{ account, error }`. The same for contacts.

### mail.newsletters

`{ account, error }`. Since `mail.store` 1.11. Follows a
[`mail.newsletters()`](#mailnewsletters) that was not `complete`: more is known about this account's
senders, or its server could not be asked and `error` says why.

### command

`{ id }`. The user ran one of this view's palette commands.

### language

`{ language }`. The user chose another language, already resolved against the
manifest's `languages`.

### action

`{ id, data }`. Another view invoked one of this view's manifest actions. The shell
already shows this view.

### show

The user picked a result of the top bar's search, and the shell shows this view.
A view that provides `mail.view` gets `{ kind: "email", account, email }` or, for a folder,
`{ kind: "mailbox", account, mailbox }` (since 1.14), one providing `calendar.view` gets
`{ kind: "event", event }`, one providing `tasks.view` `{ kind: "task", task }`, and one
providing `contacts.view` `{ kind: "contact", contact }` (since 1.14). The items have the shapes
the SDK's calls return. Show the item, such as by opening its folder and the message. Do nothing
for a `kind` you do not know.

### windowClosed

`{ data }`. Since 1.2. A window of this view's own closed through
[`shell.closeWindow()`](#shellclosewindow), which handed back `data`. Only the view in
the main window gets it, and the shell shows that view.

### filesDropped

`{ count }`. Since 1.8. The user dropped that many files on this view, and Dockpost has them:
[`mail.attach()`](#mailattach) with `from: "drop"` adds them to a draft, once. Only on Linux, where
file managers may hand the webview nothing it can read; elsewhere the view gets a `drop` event.

## Helpers

### bringsFiles()

`bringsFiles(event: DragEvent): boolean`. Since 1.8. Whether a drag brings files from outside
the view. On Linux a link from a browser can look the same, and dropping it does nothing.

### translate()

`translate(catalogs, language): (key, params?) => string`. Looks `key` up in `language`,
then in English, then gives the key back. `{name}` is replaced from `params`; a numeric
`params.count` picks `key.one`, `key.other`, … where the catalog has them.

### resolveLanguage()

`resolveLanguage(wanted, available): string`. The same tag, else its base language,
else `en`.

### errorText()

`errorText(t, error): string`. The catalog's `error.<code>` with the error's values,
else the English message the error carries.

### emailNote()

`emailNote(email: EmailData): string`. The senders and preview as a short note, for what
an action makes from an email.

### client()

`client(port, root?, language?, window?): Dockpost`. A client over an already connected
`MessagePort`, for tests. Views use `connect()`.
