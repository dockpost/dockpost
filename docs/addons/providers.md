# Writing a provider

A provider connects Dockpost to a kind of server. It signs accounts in and serves their
mail, calendars, tasks or contacts. The core caches what it serves, and views read from that
cache through the SDK. Views never talk to a provider directly.

A provider is a [WebAssembly component](https://component-model.bytecodealliance.org/)
that the core runs in wasmtime
([ADR 3](../decisions/0003-wasmtime-component-model-for-add-on-logic.md),
[ADR 4](../decisions/0004-accounts-are-sign-ins-served-by-provider-add-ons.md)). It
implements the interfaces in [`wit/provider.wit`](../../wit/provider.wit) and reaches the
outside world only through what the core imports into it.

The example to read alongside this page is
[`examples/notebook`](../../examples/notebook): a tasks provider that keeps its tasks in
its own database, so it runs without a server.

## Pick a world

A world in `provider.wit` names what a component imports and exports. Pick the one that
matches the contracts the provider serves:

| World | Exports | Manifest `provides` |
|---|---|---|
| `account-provider` | `account` | none: the base the others include |
| `mail-provider` | `account`, `mail-store` | `mail.store` |
| `calendar-provider` | `account`, `calendar-store` | `calendar.store` |
| `calendar-reminders-provider` | `account`, `calendar-store`, `calendar-reminders` | `calendar.store` |
| `tasks-provider` | `account`, `tasks-store` | `tasks.store` |
| `contacts-provider` | `account`, `contacts-store` | `contacts.store` |
| `mail-and-calendar-provider` | `account`, `mail-store`, `calendar-store` | both |
| `groupware-provider` | `account`, `mail-store`, `calendar-store`, `tasks-store` | all three |
| `mail-html-provider` | `account`, `mail-store`, `mail-html` | `mail.store` |
| `mail-attachments-provider` | `account`, `mail-store`, `mail-attachments` | `mail.store` |
| `mail-files-provider` | `account`, `mail-store`, `mail-files` | `mail.store` |
| `mail-recipients-provider` | `account`, `mail-store`, `mail-recipients` | `mail.store` |
| `mail-headers-provider` | `account`, `mail-store`, `mail-headers` | `mail.store` |
| `mail-headers-many-provider` | `account`, `mail-store`, `mail-headers-many` | `mail.store` |
| `mail-bodies-provider` | `account`, `mail-store`, `mail-bodies` | `mail.store` |
| `mail-search-provider` | `account`, `mail-store`, `mail-search` | `mail.store` |
| `mail-embedded-provider` | `account`, `mail-store`, `mail-embedded` | `mail.store` |
| `mail-attachment-data-provider` | `account`, `mail-store`, `mail-attachment-data` | `mail.store` |
| `mail-watch-provider` | `account`, `mail-store`, `mail-watch` | `mail.store` |
| `mail-find-provider` | `account`, `mail-store`, `mail-find` | `mail.store` |
| `mail-source-provider` | `account`, `mail-store`, `mail-source` | `mail.store` |
| `mail-answers-provider` | `account`, `mail-store`, `mail-invitations`, `mail-answers` | `mail.store` |
| `calendar-files-provider` | `account`, `calendar-store`, `calendar-files` | `calendar.store` |
| `calendar-guests-provider` | `account`, `calendar-store`, `calendar-reminders`, `calendar-guests` | `calendar.store` |
| `mail-meetings-provider` | `account`, `mail-store`, `mail-meetings` | `mail.store` |

Every world imports `http`, `connections` (since 1.9), `servers` (since 1.11) and `database`, and exports `account`. The stores share
the `account` record and the `error` variant from `types`.

A mail provider that can send HTML also exports `mail-html` (since 1.1); one that serves
attachments exports `mail-attachments` (since 1.2), one that sends files exports
`mail-files` (since 1.3), one that names everyone a message went to, Cc included,
exports `mail-recipients` (since 1.4), and one that hands out an email's headers exports
`mail-headers` (since 1.5), which Dockpost needs to unsubscribe from mailing lists. Since
1.6, `mail-bodies` lets Dockpost keep recent messages for reading offline, and `mail-search`
lets it search on the server. Since 1.7, `mail-embedded` names the images a message shows in
its text. Since 1.8, `mail-folders` creates, renames, moves and removes folders, and `mail-rules`
has the server sort incoming mail
([ADR 20](../decisions/0020-rules-run-on-the-server-and-foreign-ones-stay.md)). Since 1.9, `mail-attachment-data` reads attachments that have no URL, and
`mail-watch` waits for new mail over the provider's own connection. Since 1.10, `calendar-reminders` reads and writes the
reminders of events. Since 1.11, `contacts-store` serves contacts, and `mail-headers-many` returns the
headers of many emails at once, which Dockpost needs to list newsletters. Since 1.13, `mail-find` searches on the server by sender, folder,
date and more, and `mail-source` hands out a message as it was sent
([ADR 30](../decisions/0030-a-search-can-name-sender-folder-and-date.md)). Since 1.14, `mail-invitations` finds
the invitation to a meeting in a message, `mail-answers` sends the answer, and `calendar-files` keeps the
meeting in the calendar
([ADR 31](../decisions/0031-invitations-are-answered-in-the-message-and-only-on-a-click.md)). Since 1.15,
`calendar-guests` lets events have guests. If its server does not invite them, Dockpost does, which also
takes `calendar-files` and `mail-meetings`
([ADR 32](../decisions/0032-the-server-invites-guests-and-dockpost-only-where-it-does-not.md)). To add them to a world that serves more, write the world inline:

```rust
wit_bindgen::generate!({
    inline: "
        package example:provider;
        world provider {
            include dockpost:provider/groupware-provider@1.15.0;
            export dockpost:provider/mail-html@1.15.0;
            export dockpost:provider/mail-attachments@1.15.0;
            export dockpost:provider/mail-files@1.15.0;
            export dockpost:provider/mail-recipients@1.15.0;
            export dockpost:provider/mail-headers@1.15.0;
            export dockpost:provider/mail-bodies@1.15.0;
            export dockpost:provider/mail-search@1.15.0;
            export dockpost:provider/mail-embedded@1.15.0;
            export dockpost:provider/mail-folders@1.15.0;
            export dockpost:provider/mail-rules@1.15.0;
            export dockpost:provider/mail-attachment-data@1.15.0;
            export dockpost:provider/mail-watch@1.15.0;
            export dockpost:provider/mail-headers-many@1.15.0;
            export dockpost:provider/contacts-store@1.15.0;
        }
    ",
    path: "wit",
    world: "example:provider/provider",
    generate_all,
});
```

## Set up the crate

Rust with [`wit-bindgen`](https://github.com/bytecodealliance/wit-bindgen) is the tested
way. Copy `wit/provider.wit` into your crate, then:

```toml
# Cargo.toml
[lib]
crate-type = ["cdylib"]

[dependencies]
wit-bindgen = "0.64.0"
```

```rust
// src/lib.rs
wit_bindgen::generate!({ world: "tasks-provider", path: "wit" });

use exports::dockpost::provider::account::{self, SignedIn};
use exports::dockpost::provider::tasks_store::{self, Account, Changes, Details, Error};
use dockpost::provider::{database, http};

struct MyProvider;

impl account::Guest for MyProvider { /* sign_in */ }
impl tasks_store::Guest for MyProvider { /* sync, create, update, remove */ }

export!(MyProvider);
```

Build it for WASI 0.2, which produces a component directly:

```sh
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
```

The file lands at `target/wasm32-wasip2/release/<crate>.wasm`, with the crate name's `-`
written as `_`.

Other languages work if they produce a WASI 0.2 component for one of these worlds, but
none of them is tested yet.

## The manifest

```toml
key      = "RWQ…"               # your public key, as for a view
id       = "org.example.notebook"
version  = "0.1.0"
provides = ["tasks.store"]
network  = []                   # other hosts it may reach, without credentials

[contributes.account]
discovery = ["domains"]
domains   = ["notebook.example"]
server    = "https://notebook.example"
sign-in   = ["password"]
```

A provider needs no `permissions`, `languages` or `[contributes.rail]`: it has no SDK
calls and no strings of its own, and Settings lists it by its `id`.

`[contributes.account]` tells the core how to find a server for an address and how to
sign in:

| Field | What it does |
|---|---|
| `discovery` | `jmap`: look for a JMAP session at the address's domain, then at `mail.` and `jmap.` hosts. `domains`: the address's domain is one of `domains`, served at `server`. `mail-servers` (since 0.15): an IMAP and an SMTP server, see [below](#finding-mail-servers). A user can always type a server's address instead. |
| `domains`, `server` | For `domains` discovery. |
| `[[contributes.account.servers]]` | For `mail-servers` discovery: well-known servers that need no search. |
| `sign-in` | `password` (a username and an app password) and `browser` (OAuth in the system browser), in the order offered. |
| `[contributes.account.oauth]` | For `browser` sign-in against a fixed identity provider: `authorization-endpoint`, `token-endpoint`, `client-id` and `scopes`. Without it, the core uses the server's own OAuth metadata, or asks the user. |
| `[contributes.account.oauth.connections.imap]` | A server that takes a token of its own from the same sign-in: `server`, such as `imaps://imap.example.com`, whose host is also in `network`, and `scopes`. `connections.open("imap")` then signs in there, or answers `not-permitted` for accounts that have not agreed yet: return `unsupported` from `wait`, and mail is looked for every minute. Needs `requires = ["dockpost.provider ^1.12"]`. |

#### Finding mail servers

A provider that speaks IMAP and SMTP over [`connections`](#connections) finds its accounts with
`mail-servers`:

```toml
requires = ["dockpost.provider ^1.9"]

[contributes.account]
discovery = ["mail-servers"]
sign-in   = ["password"]

[[contributes.account.servers]]
domains = ["example.com", "example.net"]
imap    = "imaps://imap.example.com"
smtp    = "smtp://smtp.example.com"
```

`imaps` and `smtps` encrypt from the start, on ports 993 and 465; `imap` and `smtp` use STARTTLS, on
ports 143 and 587. A port in the URL replaces these. For an address, the core tries in this order:

1. JMAP, if an installed provider speaks it
2. the `servers` in the manifest
3. the file the domain publishes for mail clients (`config-v1.1.xml`), at `autoconfig.<domain>` and
   under `/.well-known/autoconfig/`, over HTTPS only; the address itself is not sent
4. `imap.` and `mail.` for receiving, `smtp.` and `mail.` for sending, if they answer with a valid
   certificate

The provider may also serve calendars, tasks and contacts from DAV servers beside the mail servers
(since 1.11, [ADR 24](../decisions/0024-the-imap-provider-serves-calendars-tasks-and-contacts-over-dav.md)).
A `servers` entry names them with `caldav` and `carddav`, whole HTTPS URLs without a path. For
other addresses the core asks the mail domain, the mail server and the hosts `caldav.` and
`carddav.` for `/.well-known/caldav` and `/.well-known/carddav`, without credentials. If a server spreads one account over several hosts,
such as `p01-caldav.example.com`, `dav-domain = "example.com"` lets `http` reach those too. In
`sign-in`, [`servers.url()`](#servers) says which there are: check each, and leave out of `contracts`
what one refuses. An account whose servers are all DAV has no mail; `sign-in` then gets the DAV
server's URL.

The user sees both servers before the password is asked for, and can change them. `sign-in` gets the
IMAP server's URL.

The core runs the sign-in flow itself and keeps the credentials in the system keychain.
The provider never sees a password or a token, nor the username. The core does not
contact the server before `sign-in`: checking the credentials there is the provider's
job, and a provider whose server has nothing to check, like Notebook, may skip it.

## What the core gives a provider

### `http`

`http.send(request)` makes one HTTPS request, or plain HTTP on loopback.

- To the **account's origin**, the core attaches the account's credentials and renews
  expired OAuth tokens on its own.
- To the account's **DAV servers** too, since 1.11 (see [`servers`](#servers)).
- To the hosts in `network`, it sends the request without credentials.
- Anything else fails with `not-permitted`.
- Any method: `get`, `post`, `put`, `patch`, `delete`, or `other("PROPFIND")`.
- `headers` go out as given, except `authorization`, `cookie` and the connection's own
  headers (`host`, `content-length` and the like): the core sets those, and refuses a
  request that names one.
- Bodies are text: JSON unless `headers` name another `content-type`, such as
  `application/xml` for CalDAV.
- Redirects are returned, not followed: the provider decides whether to follow one, from
  the `location` among the response's `headers`. Header names arrive in lowercase.
- Responses are capped at 64 MiB.

### `connections`

Since 1.9, for servers that speak IMAP and SMTP
([ADR 21](../decisions/0021-imap-providers-speak-over-connections-the-core-signs-in.md)).
`connections.open(service)` connects to the account's own server for `imap` or `smtp`, encrypts the
connection and signs in. What you get is ready for the first command, such as `CAPABILITY` or `EHLO`.

- `address()` is the mail address the user signed in with, which IMAP cannot tell. Use it for the
  account's `name` and as the sender when a message names none. The username may be another word.
- You name a service, never a host. An account without a server for it fails with `not-permitted`.
- `read(wait)` returns what has arrived, in whatever pieces it comes; `none` if nothing came within
  `wait` milliseconds, and an empty list once the server has closed the connection.
- `write(parts)` sends bytes and, within `mail-files.submit`, ranges of the message's files as base64
  in lines of 76 characters, so that the files never pass through the provider.
- The connection closes when you drop it, or with the instance at the end of the operation.
- What the server sends is untrusted input: check lengths before you allocate for them.

A provider that needs `connections` puts `requires = ["dockpost.provider ^1.9"]` into its manifest.
How the core learns the account's servers is under [Finding mail servers](#finding-mail-servers).

### `servers`

Since 1.11. `servers.url(service)` returns the URL of the account's server for `caldav` or `carddav`, or
none. `http` reaches these with the account's credentials.

### `database`

`database.execute(sql, params)` and `database.query(sql, params)` work on the add-on's
own SQLite database. The core keeps it encrypted, next to its cache.

- It holds only the add-on's own tables: there is no other database to attach, and no
  pragmas.
- Limits: at most 100 MiB, five seconds per statement, 10,000 rows per query.
- Removing the add-on deletes the database.

### WASI basics

Clocks, random numbers and standard output, which Rust's `std` needs on
`wasm32-wasip2`. There are no files, sockets or environment variables: servers are
reached through `http` and `connections` alone.

### Limits

Every call runs under limits. A call that goes past one is stopped and fails:

- Fuel of about five billion WebAssembly instructions. Waiting on the network is free.
- 256 MiB of memory.
- Five minutes of wall-clock time, network included. `mail-watch.wait` may take 29, and
  `mail-files.submit` over `connections` gets more time for larger files.

Don't keep state in memory between calls: the core may start a fresh instance for each
operation. Keep it in the sync state the core hands back, or in the database.

## The contracts

### `account.sign-in`

`sign-in(server)` runs once, when the user adds an account. `server` is the address the
user signed in at. The core attaches the fresh credentials to requests to its origin.
Check them, then return:

- `remote-id`: the server's own ID for the account
- `name`: a name for people, such as the address
- `server`: the URL to serve the account from, on the same origin
- `contracts`: what the account offers, such as `["mail.store", "calendar.store"]`

The core names the account after the provider, the server and `remote-id`, such as
`org.example.notebook:https://notebook.example:jane`. Signing in again with the same
three updates that account instead of adding one, so derive `remote-id` from the server
or the sign-in, never at random.

An empty `contracts` list fails the sign-in with "offers nothing Dockpost can use".
Return `unauthorized` when the server rejects the credentials, and `redirected(url)` when
the server sends the sign-in elsewhere, such as to a login page in front of it. The
other errors are those of [Errors](#errors).

### Syncing

Each store has a `sync` that returns one round of `changes` since a `state`. The state
is a string of your own; the core stores it between syncs and passes it back:

- A state of `none` asks for everything.
- `…-reset: true` makes the core drop what it cached before applying the round.
- `more: true` makes the core call `sync` again at once, with the new state. Use it to
  page through a large first sync.
- The list of mailboxes, calendars or task lists in a round is the complete set when
  the contract says so; the core drops the others.

`calendar-store.sync` also receives a `window`, a `span` of time to serve, and sends
occurrences: the server expands recurring events
([ADR 5](../decisions/0005-calendar-events-sync-as-occurrences-in-a-window.md)).
The window is a pair of UTC timestamps in milliseconds, from 60 days before the current
month's start to 305 days after it; it moves when the month changes. Keep the window in your
`state` and answer a changed window with a reset. All-day events are placed by their UTC
days. A `color` of `none` lets the view pick one.

A provider whose events have reminders also exports `calendar-reminders`. The core then calls its
`sync`, `create` and `update` instead of those in `calendar-store`. Reminders are minutes before the
start; `sync` names them for every event it sends, by the event's ID. When they first come with an
update of your add-on, answer the state from before with a reset, or the core never learns those of
events it has
([ADR 23](../decisions/0023-dockpost-reminds-of-events-itself.md)).

The core syncs each account every five minutes, again after each write, and mail at once
when its `push-url` announces a change or `mail-watch` hears of one. Without either, it asks for mail
every minute. After a failure it retries with a backoff from 15 seconds to five
minutes. `mail-store` adds `push-url` and `is-change` for servers that announce changes over
server-sent events.

`mail-watch.wait` is for servers that announce changes over a connection, such as IMAP's `IDLE`. The
core asks it instead of `push-url` and calls it again and again in one instance, the only case where
an instance stays, so the connection can stay open in between. Return `listening` once the server has
begun to tell, `changed` when something is new, and `nothing` after 25 minutes at most.

The Notebook example returns everything every time, with `tasks-reset`. A provider for
a real server keeps a state such as a JMAP `state` string or a delta link, and returns
only what changed.

`mail-store.sync` should bring every email the account has, newest first, a page per round:
return some hundred, set `more`, and keep in `states` where the next page starts. Report
changes in every round too, so new mail does not wait for old
([ADR 17](../decisions/0017-the-device-holds-the-whole-list-and-recent-messages.md)).

After an update of the provider the core runs `sign-in` once more for every account that signed in
with a password, so an account gets the contracts the new version adds. One that signed in through
`[contributes.account.oauth]` gets them when the user signs in again; Dockpost says so.

### Writing

`create`, `update` and `remove` change the server; `create` returns the new item's ID.
A missing item in `remove` is not an error. IDs must be unique within the account and
stable across syncs, or the views lose track of what the user selected. A store the
server serves read-only, such as a holiday calendar, returns `failed` from every write. `mail-store.submit` must be idempotent by
`message-id`: a retry after a lost answer must not send twice.

A message with an HTML body comes to `mail-html.save-draft` and `mail-html.submit`
instead, if the provider exports them, with the same `outgoing` record and the body,
already sanitized. `outgoing.text` is its plain-text alternative: send both, as
`multipart/alternative` where the server builds the MIME message. A provider without
`mail-html` gets the text alone.

`mail-attachments.attachments` lists an email's attachments; it returns no bytes. Each
names a `url` on the account's origin, such as a JMAP download URL, and the core
downloads the file from there itself, with the account's credentials, when the user
saves it. The `id` must stay the same for the same attachment between calls.

Where there is no such URL, leave `url` empty and export `mail-attachment-data`. The core then
opens a `reader` and calls `next` until it returns nothing. Hand the bytes on in pieces of some MiB
at most, already decoded.

`mail-files.submit` sends a message with files. It returns the next upload as a method, a
URL and a body put together from text and byte ranges of the files, plain or as base64;
the core makes the request and calls `submit` again with the answer, until it returns
`sent`. What the provider must remember between calls, such as the IDs of finished uploads,
goes into `state`. The URL follows the rules of `http`. After a failure the core starts over
without an answer, so a message left unsent by an earlier attempt must be removed, not sent:
files may be missing from it. Without `mail-files`, users cannot attach files at all
([ADR 13](../decisions/0013-the-core-sends-files-in-steps-providers-name.md)).

`mail-headers.headers` returns the headers asked for as the message has them: raw values,
still folded, and one entry per occurrence. The core reads them.

`mail-headers-many.headers` does the same for up to 100 emails at once. The core asks it for the
newest message of each frequent sender, to find the newsletters among them
([ADR 27](../decisions/0027-the-core-lists-newsletters-from-one-message-per-sender.md)).

`contacts-store.update` names the fields that `changed`. Write those and nothing else: a contact on
the server usually holds more than Dockpost shows, such as a photo, and `more` in `contact` says so.
Entries keep the `id` you gave them, so what belongs to an address that stays can stay as well.
A `birthday` may lack its year (`--02-29`)
([ADR 25](../decisions/0025-contacts-are-a-contract-of-their-own.md)).

`mail-bodies.bodies` returns the bodies of up to 20 emails, each as `mail-store.body` would.
`mail-search.search` returns the newest emails that contain all the words, as `sync` would
return them. The core shows them after its own results.

`mail-embedded.images` lists the images of an email that have a content ID, each with that ID,
without angle brackets, and the file as `mail-attachments` would list it. The core downloads one
when the message shows it, up to 20 MB each
([ADR 18](../decisions/0018-images-inside-a-message-load-from-its-own-address.md)).

### Errors

Each store interface has the same four errors; `account` adds `redirected`. Pick the one that says what happened:

| Error | When |
|---|---|
| `unauthorized` | The server rejected the account's credentials. |
| `not-permitted` | The provider tried to reach a URL it may not. `http.send` returns it; pass it on. |
| `unreachable` | The server could not be reached or failed. The same call may succeed later. |
| `failed` | The server refused the call. Repeating it will not help. |

## Packaging

A provider's package holds `addon.toml` and `component.wasm`, signed like any other
package:

```sh
mkdir package
cp addon.toml package/
cp target/wasm32-wasip2/release/my_provider.wasm package/component.wasm
dockpost-package pack package --key ~/.config/dockpost/author.key
```

Installing it shows that the add-on sets up accounts. Its accounts then appear under
Accounts like any other, and their contracts can be switched off per account.
`scripts/build-example.sh` packs `examples/notebook` this way. The end-to-end test
`e2e/examples.test.mjs` installs it, adds an account, and creates a task through it.

## Testing

Put the logic that turns server answers into `changes` into plain functions and test
them with `cargo test` on the host. The generated bindings only link inside the
component, so everything that calls `http` or `database` is tested in the app: install
the package, add an account, and watch it sync. `e2e/examples.test.mjs` shows how to
automate that.

See [Writing add-ons](README.md#packaging-and-signing) for keys and signing.
