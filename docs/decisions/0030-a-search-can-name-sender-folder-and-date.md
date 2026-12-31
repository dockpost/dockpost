# 30. A search can name sender, folder and date, and a message shows as it was sent

- Status: accepted
- Date: 2026-12-31

## Context

People who come from another mail app look for two things that Dockpost lacks
([#267](https://github.com/dockpost/dockpost/issues/267)): a search for "mails from Maria since
October with an attachment", and the source of a message, to see where it came from or to hand it on
as a file.

`mail-search` ([ADR 17](0017-the-device-holds-the-whole-list-and-recent-messages.md)) takes words only.
A new field in it would break every provider built so far ([versioning](../addons/versioning.md)).

## Decision

### The query stays one line of text

The top bar understands `from:`, `to:`, `subject:`, `in:`, `before:`, `after:` and `has:attachment`,
as many mail apps do. Buttons under the search field type them, so nobody has to know them. Text that
is none of these is searched for as it is: a mistyped filter finds too little, but never fails.

- `in:` takes a part of a folder's name, or what it is for, such as `in:inbox`.
- Dates are `2026`, `2026-10` or `2026-10-05`, in the device's time zone.
- With a filter, only emails are returned: events, tasks and contacts have no sender or folder.

The core reads the query, not the providers and not the views. So it means the same in every account.

### Two new optional interfaces

- **`mail-find`** gets the query in parts and searches on the server. A provider without it is asked
  through `mail-search` with the words, and the core drops what does not fit. A search without any word is
  then answered from this device.
- **`mail-source`** hands out the whole message, as a URL the core downloads or as data.

A server may return more than fits. The core checks sender, subject, folder, date and attachment of every
result again. It does not check recipients: an email in the list does not name all of them.

### The source is text

`mail.source()` returns the first MiB as text, for reading. `mail.saveMessage()` saves the whole message as
an `.eml` file in the downloads folder, without passing it through the view. Both need `mail:read`, which
already covers everything a message holds. An account without `mail-source` lacks `source` in its
`features`, so a view does not offer what cannot work.

This raises `dockpost.provider` to 1.13 and `mail.store` to 1.12.

## Consequences

- Keywords are English in every language. The buttons are translated.
- The core also finds emails on the device by the names of their attachments, but only those whose
  attachments were listed once.
- Until a provider exports `mail-find`, a filtered search finds older mail only as far as the words lead
  there.
