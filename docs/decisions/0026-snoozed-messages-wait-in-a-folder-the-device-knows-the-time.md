# 26. Snoozed messages wait in a folder, and the device knows the time

- Status: accepted
- Date: 2026-12-31

## Context

A snoozed message leaves the inbox and comes back unread at a chosen time
([#232](https://github.com/dockpost/dockpost/issues/232)). No server we support offers this to other
programs:

- [RFC 9979](https://www.rfc-editor.org/rfc/rfc9979.html) registers the mailbox attribute `Snoozed`, for a
  folder that the *server* empties at the right time. It leaves open how a program tells the server the
  time.
- The [draft](https://datatracker.ietf.org/doc/html/draft-ietf-extra-email-snooze) that did define this
  for IMAP and JMAP has expired. It has servers refuse messages moved into that folder by hand.

## Decision

**Snoozing moves the message into an ordinary folder on the server, and the core keeps the time on the
device.** At that time the core moves it back and marks it unread.

- **The folder is called "Snoozed"**, at the top level. The core creates it on first use, or takes one
  with that name. It does not set the attribute, which would promise that the server does the work. Views
  get it with the role `snoozed` and show it in the user's language.
- **A message comes back into the folder it came from**, or into the inbox if that is gone. On this
  device it stands at the top, sorted by the time it came back. Its date stays what it is.
- **Snoozing needs Dockpost to run at that time**, as sending later does
  ([ADR 15](0015-the-core-holds-messages-back-itself.md)). Otherwise the message comes back at the next
  start. Without a connection it goes into the queue like any other change.
- **A new message in the conversation brings it back at once.** Whoever waits for an answer wants to see
  it.
- **Moving a message out of the folder ends the snooze**, here or in another program.
- A message in the folder that has no time on this device, such as one snoozed on another, is shown
  without a time. It can be given one or be brought back.

`mail.store` 1.11 has `mail.snooze()` and `mail.unsnooze()`, for many messages at once, and
`snoozedUntil` on an email. The core sends the usual notification when a message comes back.

## Consequences

- The inbox is empty on the phone as well, and nothing can get lost: without Dockpost the messages are
  in a folder that everyone can open.
- Two devices do not share the times. If they are to, the time belongs into the sync between devices
  ([#206](https://github.com/dockpost/dockpost/issues/206)).
- It works with every account that can create folders, and needs nothing new from providers.
- Another program shows a message that came back at its old place, by its date.

## Alternatives

- **Only hide it on this device.** The message would still be in the inbox on the phone.
- **The time as a keyword on the message.** Other devices with Dockpost could read it, but not every
  server keeps keywords of one's own, and every other program would show or keep a strange label.
