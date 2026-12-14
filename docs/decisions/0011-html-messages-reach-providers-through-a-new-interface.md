# 11. HTML messages reach providers through a new interface

- Status: accepted
- Date: 2026-12-14

## Context

People want simple formatting when writing a message: bold, italic, lists, quotes and
links ([#117](https://github.com/dockpost/dockpost/issues/117)). That needs an HTML body.
The provider contract `dockpost:provider@1.0.0` carries messages as the `outgoing` record,
which has only `text`. The component model checks types exactly, so one new field in
`outgoing` would break every provider built against 1.0
([versioning](../addons/versioning.md)).

## Decision

`dockpost:provider` 1.1.0 adds an interface `mail-html`, which a mail provider may export
next to `mail-store`. Its `save-draft` and `submit` take the same `outgoing` record plus
the HTML body; `text` stays the plain-text alternative. The world `mail-html-provider`
names it.

- The core passes a message with an HTML body to `mail-html` when the provider exports
  it, and to `mail-store` otherwise, which sends the text alone. Messages without HTML
  always go to `mail-store`.
- Views write HTML through `mail.store` 1.1: an optional `html` in `OutgoingMessage`.
  The view derives `text` from it, so every provider and every recipient gets a readable
  message.
- The core sanitizes the HTML before it keeps a draft: formatting, lists, quotes and
  links survive; scripts, styles, forms, frames and images, which could reach out, go.

## Consequences

- Providers built against 1.0 keep working and keep sending text.
- The JMAP provider sends `multipart/alternative` with both parts; the Outlook.com
  provider sends the HTML, from which Microsoft derives the text.
- A future feature of this kind (attachments, for example) arrives the same way: a new
  interface beside the old one, never a changed record.
