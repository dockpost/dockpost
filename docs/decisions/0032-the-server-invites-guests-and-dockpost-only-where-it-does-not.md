# 32. The server invites guests, and Dockpost only where it does not

- Status: accepted
- Date: 2027-01-01

## Context

Events are to have guests who get invitations and whose answers show on the event
([#275](https://github.com/dockpost/dockpost/issues/275)). Answering invitations of others is
[ADR 31](0031-invitations-are-answered-in-the-message-and-only-on-a-click.md).

The accounts differ in who does the work:

- **Outlook** sends invitations to all guests of a new event, which
  [cannot be configured](https://learn.microsoft.com/en-us/graph/api/user-post-events). Deleting the event
  [sends a cancellation](https://learn.microsoft.com/en-us/graph/api/event-delete). The answers stand on the event.
  The permission for that, `Calendars.ReadWrite`, is one that accounts already have.
- **CalDAV servers with `calendar-auto-schedule`** ([RFC 6638](https://www.rfc-editor.org/rfc/rfc6638.html)) do
  the same once an event with guests is stored. Tested with Stalwart 1.2.4: the guest got one mail each for the
  invitation, the change and the cancellation, and the answer to it stood on the event without any help.
- **Other CalDAV servers**, such as Radicale, only store the event.

The events of `calendar.store` have no guests and no organizer. A view with `calendar:write` can change the
user's own calendar, but cannot choose whom that reaches.

## Decision

### Whoever can, does it all

If the server invites guests, Dockpost stores the event and sends nothing. The answers come with the sync,
also those that arrived while Dockpost was closed.

Otherwise the core sends the mails itself (`REQUEST` and `CANCEL`,
[RFC 5546](https://www.rfc-editor.org/rfc/rfc5546.html)), through the account's own mail. The event is stored with
`SCHEDULE-AGENT=CLIENT` at each guest, so that nobody gets two. This needs an account with both mail and a
calendar. An account with neither way offers no guests.

### Answers the server does not take in are read from their mail

For those accounts, a message with a guest's answer shows who answered what, and opening it puts that on the
event. It tells nobody and changes nothing else, so it needs no click. The answer counts only if the guest is on
the event and is also the sender of the message. Otherwise the message shows it and leaves the event alone. A sender can be forged, but all that does is show a
wrong answer on the event.

### Inviting is a permission of its own

`calendar.store` 1.2 brings guests, the organizer and each guest's answer, and says for each calendar whether it
takes guests. The provider interface 1.15 gets an optional `calendar-guests` for that.

Adding guests needs the new permission `calendar:invite`. Otherwise every calendar add-on could send mail with
text of its own to anyone. Changing or deleting an event that has guests already stays with `calendar:write`, as
the contract promised: on servers that invite, that tells them today.

The calendar also asks for `contacts:read`, to suggest people. An update that asks for new permissions does not
install on its own ([ADR 28](0028-add-ons-update-on-their-own-at-start.md)), so users agree to this one once.

### Nothing goes out by surprise

- With guests, the button says "Send" instead of "Save".
- Deleting such an event asks first and says that the guests will be told.
- Changing only what concerns the user, such as a reminder, sends nothing where Dockpost sends the mails.
  Elsewhere the server decides.
- A meeting of someone else shows its organizer and guests. Only reminders can be changed there. Deleting
  it asks first, as some servers then tell the organizer.

### A day can be opened in the calendar

Actions between add-ons take a third kind, `date`. The calendar accepts it, and an invitation uses it to open its
day.

## Consequences

- Most accounts need no new mail code, and their answers show up on all devices.
- Two paths have to be tested: Stalwart for servers that invite, Radicale with a mail server for the others.
  Outlook.com can only be checked with a real account.
- Without a server that helps, an answer shows on the event only after its message was opened in Dockpost.
- The calendar needs one agreement from everyone who has it installed.
- Left out for now: free and busy times of guests, rooms, optional guests, suggested times and comments.
