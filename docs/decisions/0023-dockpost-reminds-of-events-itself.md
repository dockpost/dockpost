# 23. Dockpost reminds of events itself

- Status: accepted
- Date: 2026-12-30

## Context

Dockpost showed calendars but never said that an event was about to start
([#223](https://github.com/dockpost/dockpost/issues/223)). Servers keep reminders with each event
(JMAP's `alerts`, Outlook's `reminderMinutesBeforeStart`), and leave it to every program that shows
the calendar to act on them. Providers had no way to hand them on, and `dockpost:provider`'s
existing records cannot take another field without breaking every component built before.

## Decision

- **A reminder is a number of minutes before the start.** That is what the servers keep and what
  people choose. An all-day event starts at midnight where the user is.
- **An optional interface, `calendar-reminders`** (`dockpost:provider` 1.10), has `calendar-store`'s
  `sync`, `create` and `update` once more, with reminders. The core calls it instead, so that
  reminders cost no second request. An older provider keeps working, and its calendars say in
  `reminders` that their events have none.
- **The core decides what is due, from the cache**, so reminders come without a network. It looks
  for those that came since the last look. That time is kept, so a reminder that came while the
  computer slept or Dockpost was closed still shows, unless the event is over.
- **The app shows them as the system's notifications**, also while the user looks at Dockpost: the
  event may be in none of the open views. A click opens the event in the calendar. The settings
  can turn them off, apart from those about new mail.
- Reminders left out of a change stay as they are on the server, among them those that Dockpost
  does not show, such as emails.

## Consequences

- Dockpost has to run, if only in the background
  ([ADR 19](0019-dockpost-runs-on-when-its-window-is-closed.md)). Nothing reminds after quitting.
- A program on the same computer that shows the same calendar reminds as well.
- A reminder whose time has passed when its event first arrives does not show.
- There is no snooze and no list of missed reminders.
- Reminders at a fixed time (JMAP's `AbsoluteTrigger`) are not read.
