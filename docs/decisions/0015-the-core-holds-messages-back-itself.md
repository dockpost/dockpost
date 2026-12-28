# 15. The core holds messages back itself

- Status: accepted
- Date: 2026-12-28

## Context

Undoing a sent message ([#171](https://github.com/dockpost/dockpost/issues/171)) and sending
one later ([#172](https://github.com/dockpost/dockpost/issues/172)) both need a message that
is on its way but not out yet. JMAP servers can hold a message (`FUTURERELEASE`), and
Stalwart announces 30 days. For Outlook.com, Microsoft documents no way to do so: neither the
send call nor the extended properties say anything about personal accounts, or about taking a
message back.

The outbox already keeps messages across restarts and sends each exactly once.

## Decision

**A message waits in the outbox until its `sendAt`**, for every provider alike. Undo is the
same with a few seconds: the view passes a time close by, and takes the message back with
`mail.editSend`. A message is either in the outbox or handed to the provider, never both, so
taking it back cannot race with sending it.

- **Sending later needs Dockpost to run at that time.** Otherwise the message goes out at the
  next start. Views have to say so where the user picks the time.
- **Quitting sends what is due within 15 seconds**, and waits up to 20 seconds for that.
  Nobody who sends a message and closes the app expects it to stay behind.
- **Holding on the server may come later** for JMAP, as a provider interface of its own. The
  calls views use would stay the same.

## Dropped files

On Linux replaced by [ADR 16](0016-dropped-files-reach-the-core-on-linux.md).

Files dragged onto a message ([#174](https://github.com/dockpost/dockpost/issues/174)) reach
the view, not the core as [ADR 13](0013-the-core-sends-files-in-steps-providers-name.md)
planned. Tauri's own drop handler, which would give the core their paths, turns off dragging
inside the webview on Windows, and views use that to move messages and events. So it is off,
and the view passes the content of what was dropped on it. Files picked in the dialog still
go straight to the core.

## Unsubscribing

`mail.unsubscribe` ([#173](https://github.com/dockpost/dockpost/issues/173)) needs a
message's `List-Unsubscribe` headers. Providers hand out raw headers by name (`mail-headers`),
and the core reads them, so the rules are in one place: one-click requests go only to public
host names over HTTPS, without credentials, and only after the user agreed. RFC 8058 also
asks for a valid DKIM signature over these headers. Dockpost does not check signatures yet;
the question to the user names the host instead.
