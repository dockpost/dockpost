# 21. IMAP providers speak over connections the core signs in

- Status: accepted
- Date: 2026-12-30

## Context

Most mailboxes offer IMAP and SMTP only
([#227](https://github.com/dockpost/dockpost/issues/227)). A provider add-on for them does not fit
the contract as it is:

- Providers reach servers through `http` alone and never see a password
  ([ADR 4](0004-accounts-are-sign-ins-served-by-provider-add-ons.md)). IMAP and SMTP are
  conversations over a connection, and signing in is part of them.
- An account has one server. Here it has two, one to read from and one to send through.
- The core downloads attachments from a URL
  ([ADR 12](0012-the-core-downloads-attachments-providers-name.md)), uploads files as HTTP requests
  ([ADR 13](0013-the-core-sends-files-in-steps-providers-name.md)) and hears of new mail over
  server-sent events. IMAP and SMTP have none of these.
- IMAP numbers messages per folder, so a moved message gets a new number. The core and the views
  need IDs that stay: an Undo, a change waiting in the outbox and a stored body all refer to one.
- Servers differ. Many extensions that make syncing cheap are optional.

## Decision

### The core connects and signs in, the provider speaks the protocol

`dockpost:provider` 1.9 adds an interface the core provides:

```wit
interface connections {
    /// Bytes `start` up to, not including, `end` of the file at `index`, as in `mail-files`.
    record range {
        index: u32,
        start: u64,
        end: u64,
    }

    variant part {
        bytes(list<u8>),
        /// A file of the message being sent, as base64 in lines of 76 characters. Only while
        /// sending.
        file(range),
    }

    variant error {
        unauthorized,
        not-permitted(string),
        failed(string),
    }

    resource connection {
        /// Waits up to `wait` milliseconds for data and returns what is there: `none` if nothing
        /// came, empty once the server has closed.
        read: func(wait: u32) -> result<option<list<u8>>, error>;
        write: func(parts: list<part>) -> result<_, error>;
    }

    /// The account's mail address, which neither protocol can tell.
    address: func() -> string;

    /// Connects to the account's own server for `service`, `imap` or `smtp`, and signs in.
    open: func(service: string) -> result<connection, error>;
}
```

- **The core does everything up to the end of the sign-in**: it connects, sets up TLS, reads the
  greeting and authenticates, with a password, and with #230 also with an OAuth token it renews itself. The provider gets
  the connection after that and asks for the server's capabilities on its own.
- **It reaches the account's servers only.** The provider names a service, never a host.
- **TLS always, with full certificate checks.** The core prefers TLS from the first byte (ports 993
  and 465, [RFC 8314](https://www.rfc-editor.org/rfc/rfc8314.html)). It uses STARTTLS where a server
  has nothing else, such as iCloud for sending. It then drops whatever arrived before the
  handshake, and gives up if the server does not offer STARTTLS. Only loopback may go without, as
  with `http`.
- **`service` is a string**, so that a later one, such as ManageSieve for rules, is no breaking
  change.

The parsing of what servers send stays in the provider's sandbox. The core reads only the few lines
of a sign-in.

### An account keeps an address per service

The core stores the IMAP and SMTP addresses in the keychain together with the password, so nothing
that changes the account's record can send the password elsewhere. `server` stays the IMAP one, such as
`imaps://imap.example.com`, and the account's ID comes from it, so another SMTP server does not make
another account. One username and password serve both.

### Files stay out of the provider where they can

- **Sending** uses `mail-files` unchanged. The provider writes the message and names the files as
  `file` parts, which the core streams, both to SMTP and into the Sent folder. It returns `sent`
  without asking for an upload.
- **Receiving** needs a new interface, `mail-attachment-data`: the core asks for an attachment in
  pieces and writes them to disk. An attachment with an empty `url` is read this way. These bytes do
  pass through the provider, a piece at a time, because only it can tell them from the rest of the
  conversation.

### New mail is waited for

A new interface `mail-watch` has one function, `wait`. It returns once the server listens (IMAP
`IDLE`), and called again, when something changed or when its time is up. The core syncs after the
first two and keeps the instance, and with it the connection, for the next call. Only the inbox is
watched. Everything else, and servers without `IDLE`, waits for the sync every five minutes.

### The provider gives messages IDs of its own

It keeps a table in its database from its ID to the folder, the folder's `UIDVALIDITY` and the UID.

- **When Dockpost moves a message**, the ID moves along: the server's `COPYUID` answer names the new
  UID. Without it the next sync finds the message, as if another client had moved it.
- **When another client moves it**, the ID moves along if the server has IDs of its own (`EMAILID`,
  [RFC 8474](https://www.rfc-editor.org/rfc/rfc8474.html), or Gmail's `X-GM-MSGID`), or if a message
  with the same `Message-ID` and size goes in one folder and comes in another.
  Otherwise it counts as removed and added.
- **One email in several folders** exists only where the server's own IDs say so, such as Gmail's
  labels. Without them each copy is an email, since a message to oneself is not the same in Sent and
  in the inbox.

How far the sync got is in `states`, as with every provider, so the core stores it together with
what it applied. If the database is lost, the provider starts over.

**Conversations** come from the server (`THREADID`, `X-GM-THRID`) or from `Message-ID`,
`In-Reply-To` and `References`. Equal subjects alone do not make one.

### Sync uses what the server has

| | With the extension | Without it |
|---|---|---|
| Changed flags | `CONDSTORE`: only what changed | flags of the newest 500 messages: in the inbox and in folders whose counts changed each time, elsewhere every half hour; all of them once a day |
| Removed messages | `QRESYNC`: named by the server | compare the list of UIDs when the folder's count does not add up |
| Moving | `MOVE` | copy, mark as deleted, remove by UID |
| Removing one message | `UIDPLUS` | only mark it as deleted and hide it: a plain `EXPUNGE` would also remove what other clients marked |
| Roles of folders | `SPECIAL-USE` | usual names, in English and German first |

### Sending never risks a second copy silently

SMTP cannot tell whether a message was sent before. The provider notes each `Message-ID` before it
hands the message over. If the connection breaks before the message is complete, it tries again. If
it breaks while waiting for the server's answer, it looks for the message in the Sent folder, and if
it is not there, it fails with a message that says so. The email then waits in the outbox, and the
user decides.

The provider puts the copy into Sent itself, unless the server has done so.

### What a server cannot do is not offered

Rules are left out at first, as IMAP has none; ManageSieve can bring them later. The provider does
not export `mail-rules`, and the views hide them. Folders, search, drafts and attachments work on
every server.

### Finding the servers

For an address, in this order:

1. JMAP, if an installed provider finds it: it does more with less.
2. A list of well-known domains in the provider's manifest, such as `gmx.net` and `icloud.com`.
3. The domain's own configuration file, at `autoconfig.<domain>` and `/.well-known/autoconfig/`,
   over HTTPS only.
4. `imap.`, `mail.` and `smtp.` hosts of the domain, if they answer with a valid certificate.
5. The user, who enters both servers.

The form shows both servers before it asks for the password. Mozilla's public database of providers
is not asked: it would tell a third party the user's mail domain, and we found no terms for its use by other
clients.

### Older versions refuse the add-on

The provider interface joins the contracts an add-on can require, as `dockpost.provider`. The IMAP
provider requires `^1.9`, so a Dockpost that cannot run it does not offer it.

## Consequences

- One provider covers GMX, WEB.DE, T-Online, iCloud, Yahoo and mailboxes with a domain of their
  own, and Gmail with an app password. Signing in with Google is separate (#230).
- The password is safe from the provider, but not what it can do: a malicious provider could read,
  delete and send mail, as with `http` today.
- The core gains a network path beside HTTP, with TLS and sign-in code that needs tests against
  hostile servers.
- Every operation connects and signs in anew. If measurements show that opening a message suffers, the
  core can keep connections for reuse, which adds a function but breaks nothing.
- Old mail has no preview text in the list unless the server offers it (`PREVIEW`): fetching the
  start of every message would make the first sync much larger.
- Changes to flags of old messages made elsewhere can take a day to show on servers without
  `CONDSTORE`.
- Tests in CI run against Stalwart, which has the extensions, and Dovecot with them switched off.

## Alternatives

- **IMAP in the core.** The provider would shrink to a thin layer, but the core would parse hostile
  input outside the sandbox, and nobody else could build such a provider.
- **Sockets for the provider.** WASI has them, but the provider would then see the password and
  could reach any host.
- **Placeholders for the password**, which the core fills in as the provider writes. Sign-in
  methods that encode or hash it would not work, and a server could echo it back.
- **Folder and UID as the ID.** It needs no table, but every move would lose the stored body, and
  an Undo would refer to a message that no longer exists.
