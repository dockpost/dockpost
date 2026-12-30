# 12. The core downloads attachments that providers name

- Status: accepted; [ADR 22](0022-a-click-opens-attachments-that-run-nothing.md) replaces its last point
- Date: 2026-12-14

## Context

People need to open the files that come with their mail. A provider add-on reaches the
server only through the core's `http` interface, whose bodies are text, and every byte
it handles passes through its WebAssembly memory, capped at 64 MiB a response.
Attachments are binary and can be large. The view, in its sandboxed iframe, can neither
write files nor should it learn where the user's folders are.

## Decision

`dockpost:provider` 1.2.0 adds an interface `mail-attachments`, which a mail provider may
export, as ADR 11 set out for new features. Its one function lists an email's
attachments: id, name, media type, size, and the URL to download each from.

- The core downloads the file itself from that URL, with the account's credentials,
  only on the account's origin, as it does for the push stream. The bytes never pass
  through the provider.
- Views get `mail.attachments()` and `mail.saveAttachment()` in `mail.store` 1.2, both
  under `mail:read`. Saving writes the file into the user's downloads folder under a
  name no other file there has, and the app shows it in the file manager. The view learns
  the file's name only.
- Dockpost does not open a saved file itself: the user opens it from the file manager,
  so an attachment never runs or opens on one click.

## Consequences

- Providers built against 1.0 or 1.1 keep working; their messages show no attachments.
- Sending attachments needs the other direction, uploading, and comes separately.
- Inline images that an HTML message refers to by `cid:` still do not show.
