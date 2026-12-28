# 13. The core keeps attached files and uploads them in steps providers name

- Status: accepted
- Date: 2026-12-20

## Context

Messages can only be sent without files ([#135](https://github.com/dockpost/dockpost/issues/135)).
ADR 12 settled the other direction: the core downloads attachments itself, and neither the
provider nor the view handles their bytes. Sending adds four problems:

- **Choosing.** The view runs in a sandboxed iframe, and what it sends to the core travels
  as JSON.
- **Keeping.** A draft survives a restart and waits in the outbox while offline. Its files
  have to do the same, even if the user moves or deletes the originals meanwhile.
- **Uploading.** Servers want the steps in opposite orders. JMAP takes each file first and
  then a message that refers to the uploads. Microsoft Graph takes the message first, then
  each file: under 3 MB as base64 inside JSON, above that in chunks of up to 4 MB to a
  pre-authenticated URL on another host.
- **Compatibility.** Dockpost 0.3 and 0.4 always offer the newest listed version of an
  add-on. A provider that imports a new interface from the core would not start there, and
  its accounts would stop working. A provider that exports one more interface still does.

## Decision

### The core owns the files

`mail.store` 1.3 adds two calls, both under `mail:write`:

- `mail.attach({ account, draft, from })` adds files to a draft. `from` says where they come
  from: `"dialog"` opens the system's file dialog, and another draft hands over its files,
  for when the user switches the sender. Forwarding can later add an email's attachment as
  a third source.
- `mail.detach({ account, draft, file })` removes one.

Drafts list their files with id, name, media type and size. The view never gets a file's
path or content, and a view cannot attach a file the user did not pick.

The core copies each file into the encrypted cache when it is attached. The files belong to
the draft, move with it into the outbox, and go when it is sent or discarded. One message
holds at most 50 MB of files; a server with a lower limit refuses the message, which then
waits in the outbox to be edited or tried again, as it does today.

### Providers name the steps, the core uploads

`dockpost:provider` 1.3.0 adds an interface `mail-files`, which a mail provider may export:

```wit
interface mail-files {
    use types.{account, error};
    use mail-store.{outgoing};

    record file { name: string, media-type: string, size: u64 }

    /// Bytes `start` up to, not including, `end` of the file at `index`.
    record range { index: u32, start: u64, end: u64 }

    /// A request body is its parts, one after the other.
    variant part { text(string), bytes(range), base64(range) }

    record upload {
        method: string,
        url: string,
        headers: list<tuple<string, string>>,
        body: list<part>,
        /// Handed back with the answer; the core does not read it.
        state: string,
    }

    record answer {
        state: string,
        status: u16,
        headers: list<tuple<string, string>>,
        body: string,
    }

    variant step { upload(upload), sent }

    /// `submit` of `mail-store` for a message with files. The core calls it without an
    /// answer first, then with the answer to each upload, until it returns `sent`.
    submit: func(
        account: account, message: outgoing, html: option<string>,
        files: list<file>, answer: option<answer>,
    ) -> result<step, error>;
}
```

- The provider decides the order, so one interface fits both servers, and a later one that
  works differently again.
- Uploads follow the rules of `http`: the account's origin gets its credentials, the hosts
  in the manifest get none, and everything else is refused. The core bounds the number of
  steps.
- A temporary failure starts the message over at the next flush. `submit` stays idempotent
  by `Message-ID`: a provider that finds an unsent message of an earlier attempt removes it
  instead of sending it, since files may be missing from it.
- A message without files takes the same way as before.

### Files are uploaded when the message is sent

A draft saved to the server carries its text, not its files. Drafts are saved every few
seconds while writing, and each save replaces the server's copy, which would upload the
files again and again.

### A message never loses its files silently

If the account's provider does not export `mail-files`, `mail.attach` fails and says so.
Switching the sender to such an account is refused while the draft has files.

## Consequences

- Providers built against 1.0 to 1.2 keep working and send messages without files. New
  provider versions keep running in Dockpost 0.3 and 0.4.
- The mail view that attaches files requires `mail.store ^1.3`. It is listed in the
  registry only after the Dockpost release that serves it, because 0.3 and 0.4 would offer
  it anyway.
- A draft opened on another device shows no files. The compose form says that files stay
  on this device until the message is sent.
- The Outlook.com provider needs the upload host in its manifest, so its update asks for
  consent. Microsoft documents `outlook.office.com`; what personal accounts get has to be
  checked with a real one.
- The file dialog needs a new dependency, `tauri-plugin-dialog` (MIT or Apache-2.0).
- Drag and drop follows separately: the app's window receives the drop, so the shell hands
  the files to the core, and the view learns the same as after the dialog. (Built differently:
  see [ADR 15](0015-the-core-holds-messages-back-itself.md).)

## Alternatives

- **The view reads the files.** It needs no dialog in the core, but every byte would cross
  the iframe and the app as JSON, and a view would see the files' contents.
- **A function the core provides for uploads**, which the provider calls like `http`. The
  provider would be simpler to write, but it would not start in Dockpost 0.3 and 0.4.
- **Keeping paths instead of copies.** It saves space, but a file moved or changed before
  the message goes out would be missing or different.
