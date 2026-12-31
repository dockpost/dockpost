# 24. The IMAP provider serves calendars, tasks and contacts over DAV

- Status: accepted
- Date: 2026-12-31

## Context

An account over IMAP has mail only ([#228](https://github.com/dockpost/dockpost/issues/228)). Many of
the same providers keep calendars and tasks behind CalDAV and contacts behind CardDAV. Some servers,
such as Nextcloud, offer these without any mail.

- Mail and DAV often live on different hosts, but usually take the same username and password.
- Providers send credentials to the account's own origin only, which for these accounts is the IMAP
  server.
- Some send each user to a host of their own. iCloud does so.
- DAV can be refused where mail works. The mailbox at GMX that we test with takes its password for
  IMAP, and the same password gets a 401 from GMX's CalDAV and CardDAV servers.
- Google takes only OAuth for [CalDAV](https://developers.google.com/workspace/calendar/caldav) and
  [CardDAV](https://developers.google.com/people/carddav).

## Decision

### One provider, one sign-in

**The IMAP provider also serves `calendar.store`, `tasks.store` and `contacts.store`**
([ADR 25](0025-contacts-are-a-contract-of-their-own.md)). An account offers what its servers have:

- Mail with calendars, tasks and contacts, or with some of them.
- Calendars, tasks and contacts alone, for a server without mail. The account's `server` is then the
  DAV one.

If the DAV servers refuse the sign-in, the account is added with mail, and Dockpost says what is
missing. Servers that need another password take an account of their own.

The add-on keeps its ID, `dockpost.imap`, so accounts stay as they are. The store describes it by what
it connects, not by the protocol.

### The core knows the servers

Next to `imap` and `smtp`, an account can have the services `caldav` and `carddav`, stored with the
password ([ADR 21](0021-imap-providers-speak-over-connections-the-core-signs-in.md)).
`dockpost:provider` 1.11 lets the provider ask for them:

```wit
interface servers {
    /// The URL of the account's server for `service`, such as `caldav`, if it has one.
    url: func(service: string) -> option<string>;
}
```

`http` sends the credentials to the origins of these URLs too, over HTTPS only. Any other origin is
refused, also when a server points there. The exception is a domain that the provider's signed manifest
names for a listed server, such as `icloud.com`: hosts below it get the credentials as well.

### Finding the servers

For an address, in this order and over HTTPS only:

1. The list in the provider's manifest.
2. `/.well-known/caldav` and `/.well-known/carddav`
   ([RFC 6764](https://www.rfc-editor.org/rfc/rfc6764.html)) at the domain, at its `caldav.` and
   `carddav.` hosts, and at the host that serves IMAP.
3. The user, who can enter an address.

This happens without credentials. A redirect may lead to another host, as the domain itself says so
over a verified connection. The form shows the servers before it asks for the password.

DNS records (`_caldavs._tcp`) are not asked: without DNSSEC anyone on the network could answer with a
host of their own. The configuration file that names the mail servers does not help either:
[its sections for calendars and contacts](https://wiki.mozilla.org/Thunderbird:Autoconfiguration:ConfigFileFormat)
were never put to use.

### The provider keeps the calendar files and expands series itself

It stores each iCalendar object with its `ETag` in its database.

- **Sync** asks for what changed (`sync-collection`,
  [RFC 6578](https://www.rfc-editor.org/rfc/rfc6578.html)). Without that, it compares the `ETag`s of all
  objects and fetches those that differ.
- **Occurrences** come from the stored series, as in the JMAP provider. Servers can expand them
  (`expand`), but the answer lacks the time zone and the rule, which are needed to change an event.
- **Writing** changes only the properties that Dockpost shows and sends the rest back as it was, such as
  attendees and alarms of other kinds. It names the `ETag` it started from, so a change from elsewhere is
  not overwritten.
- **One occurrence** is changed with an override and removed with an exception date.

Tasks work as in [ADR 8](0008-tasks-on-jmap-servers-come-over-caldav-in-the-jmap-provider.md). The JMAP
provider keeps its own code for them. The two share a crate once a third needs it.

## Consequences

- One account and one password for everything a provider offers.
- An account added before gets the new services without being added again: the core looks for them
  once after the add-on's update.
- The password can now go to up to four hosts instead of two, all found the same careful way.
- Google's calendars and contacts wait for the sign-in with Google
  ([#230](https://github.com/dockpost/dockpost/issues/230)).
- Changes made elsewhere show at the next sync, every five minutes: DAV has no push that
  servers commonly offer.
- A server with scheduling sends invitations by itself when an event with attendees changes, as with
  JMAP.
- Tests in CI run against Stalwart, which has `sync-collection`, and against Radicale as a second
  implementation without mail.

## Alternatives

- **A provider of its own.** Simple to build, but people would add the same account twice with the same
  password, and see it twice in every list.
- **Two providers behind one sign-in.** The core would have to link accounts of different add-ons, for
  adding, removing and changed passwords. Nothing else needs that.
- **CalDAV in the core.** It would parse what servers send outside the sandbox.
