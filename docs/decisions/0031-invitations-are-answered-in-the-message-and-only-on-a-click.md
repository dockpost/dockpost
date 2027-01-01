# 31. Invitations are answered in the message, and only on a click

- Status: accepted
- Date: 2027-01-01

## Context

An invitation to a meeting is a mail with an iCalendar part
([iMIP, RFC 6047](https://www.rfc-editor.org/rfc/rfc6047.html)). Dockpost shows it as a mail with a file
nobody can use ([#270](https://github.com/dockpost/dockpost/issues/270)).

The accounts differ in who does the work:

- **Outlook** puts an invitation into the calendar when it arrives, as tentative
  ([Microsoft](https://learn.microsoft.com/en-us/graph/api/resources/eventmessagerequest)). One request
  [accepts](https://learn.microsoft.com/en-us/graph/api/event-accept) or declines it and tells the organizer.
  The permission for that, `Calendars.ReadWrite`, is one that accounts already have.
- **JMAP and IMAP** accounts get only the mail. The answer is a mail as well, and the event goes into the
  calendar over CalDAV, if the account has one.
- **Some servers**, such as Stalwart, also put an invitation into the calendar when it arrives, unanswered.
  They may refuse later changes to that copy.
- **Some CalDAV servers** mail the organizer themselves once an event with an answer is stored
  ([RFC 6638](https://www.rfc-editor.org/rfc/rfc6638.html)). With an answer from Dockpost too, the
  organizer would get two.

The events of `calendar.store` have no guests, no organizer and no identity shared with other calendars.

An invitation is also something a stranger sends. Calendars that take in every invitation are used for spam.

## Decision

### Nothing happens without a click

A message with an invitation shows the event above its text: title, time in the reader's time zone, place,
organizer, how often it repeats, and whether something else is in the calendar then. Below are "Accept",
"Maybe" and "Decline".

Reading it answers nothing and stores nothing. A changed or cancelled meeting says so and offers to update
the calendar or to remove the event. What Outlook and other servers do by themselves stays as it is.

### The core reads invitations, the providers hand them over

`dockpost:provider` 1.14 gets three optional interfaces:

- **`mail-invitations`** returns the iCalendar part of an email as text, or none. The Outlook provider
  writes one from what Graph says about the message. The core parses it, so it means the same in every account.
- **`mail-answers`** sends an answer. Either the server does all of it, as for Outlook, or the provider sends
  the mail whose `REPLY` the core wrote.
- **`calendar-files`** stores an iCalendar object under its own `UID`, or removes it. A later change then
  finds the event that an earlier answer stored.

An account without `mail-answers` shows the event and offers no answer.

### The core answers, not the view

`mail.store` 1.13 gets `mail.invitation(ref)` and `mail.answerInvitation(ref, answer)`. The view names the
message and the answer. The core takes the rest from the message itself, so a view cannot put other text or
other addresses into an answer.

- The answer goes to the organizer and comes from the guest entry that matches the account. Someone who is
  not on the guest list, for example because the mail was forwarded, can only add the event to the calendar.
- If the organizer is not who sent the message, the address that gets the answer is shown.
- The mail goes out first, then the calendar follows. If the calendar fails, the message says so and offers to
  try again. The mail is not sent a second time.
- If a server refuses to change the copy it made, the provider deletes that without telling anyone and stores
  the answered event instead.
- Events are stored with `SCHEDULE-AGENT=CLIENT` at the organizer, which tells a CalDAV server to leave the
  answer to Dockpost.
- The core keeps the last answer per meeting. An older invitation to a meeting that changed since says so and
  cannot be answered.

`mail.answerInvitation` needs `mail:send`. It also changes the calendar, which `calendar:write` guards
otherwise. That is acceptable because the view chooses only between three answers to an event that is in the
message.

### Whether the time is free, not what is there

`mail.invitation` says whether something else is in the calendar then, without a title. Titles would need
`calendar:read` for the mail view. An update that asks for a new permission does not install on its own
([ADR 28](0028-add-ons-update-on-their-own-at-start.md)), so everyone would have to agree first. A link is
to open that day in the calendar, where the titles are; it needs an action that takes a day, which 0.21 does
not have yet.

## Consequences

- No account has to sign in again, and no add-on needs a new permission.
- Answers given on another device show up for Outlook. JMAP and IMAP accounts show them only if the other
  device stored them in the calendar.
- A series is answered as a whole, or a single occurrence if the invitation is for one.
- Suggesting another time and adding a comment to an answer are left out for now.
- Guests on one's own events and sending invitations are a step of their own: they need guests in
  `calendar.store` and a form. The parser, the writer and `calendar-files` serve both.
- The JMAP and IMAP tests need an organizer with a mailbox on the test server, to check that exactly one
  answer arrives. What Outlook.com does can only be checked with a real account.
