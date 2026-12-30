# 22. A click opens attachments that run nothing

- Status: accepted
- Date: 2026-12-30

## Context

Dockpost only saved attachments to the downloads folder and showed them there
([ADR 12](0012-the-core-downloads-attachments-providers-name.md)), so that a file never opened on
one click. In a usability test people expected a click to open the file
([#220](https://github.com/dockpost/dockpost/issues/220)). Saving first does not protect them: the
next double click opens the file anyway, whatever it is.

## Decision

- `mail.openAttachment()` (`mail.store` 1.10, `mail:read`) downloads a copy and opens it in the
  user's program for its type.
- **The core decides by a list of allowed types:** text, images, PDFs, office documents, sound and
  video. It goes by the last extension of the cleaned file name, as the system does, not by the
  type the sender claims. Everything else can only be saved, among it programs, scripts, web
  pages, SVG images, archives and Office files made for macros.
- `opens` in `mail.attachments()` tells views which are which, so that they need no list.
- **The copy** lies in a folder of the app's cache that only the user can read. It is read-only, so
  that nobody loses changes made to it, and it goes away at the next start. On Windows it carries
  the mark that browsers give downloads, so Office opens it in its protected view.

## Consequences

- A program can have a flaw that a prepared document uses. The same holds for a saved file; systems
  and programs keep up to date separately from Dockpost.
- Until the next start, opened attachments lie on the disk unencrypted, as saved ones do.
- On macOS the copy carries no quarantine mark yet.
- An add-on with `mail:read` can make a file of an allowed type open. Views may do so only when the
  user asks.
