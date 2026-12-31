# 25. Contacts are a contract of their own

- Status: accepted
- Date: 2026-12-31

## Context

Dockpost completes addresses from the mail on the device but has no address book
([#231](https://github.com/dockpost/dockpost/issues/231)). JMAP servers, Outlook and CardDAV servers all
keep contacts, each with dozens of fields. Dockpost will show some of them, and must not lose the others
when a contact is changed.

We tried this with Stalwart: a contact with a photo, a birthday, a category and a field of our own kept
all of them after a change of its name and address through JMAP.

## Decision

**A new contract, `contacts.store` 1.0**, with the permissions `contacts:read` and `contacts:write`. The
provider interface `contacts-store` comes with `dockpost:provider` 1.11 and follows `tasks-store`: `sync`,
`create`, `update` and `remove`, cached by the core.

### Fields

| Field | |
|---|---|
| Name | the full name, and given name and surname if the server has them |
| Company, job title | |
| Mail addresses, phone numbers | any number, each `home`, `work`, `mobile` (phones) or without a kind |
| Postal addresses | any number: street, postcode, town, region, country |
| Birthday | with or without a year |
| Notes | |

A contact belongs to one address book, and an address book can be read-only.

- **An update names only what changed.** The provider changes these properties and leaves everything else
  on the server alone. Changing one of two addresses keeps what belongs to the other.
- **What Dockpost does not show stays**, such as photos, categories and unknown fields. The view says so
  when a contact has more.
- **A change elsewhere to another field survives.** JMAP and Outlook take changes to single properties.
  CardDAV takes whole contacts, so the provider reads the contact first and names its `ETag` when it
  writes.

### Left out at first

- **Groups.** JMAP keeps a group as a contact with members, others as a category on each contact, and
  Microsoft's documentation of contacts in Graph has none. A group on the server is not shown, and stays.
- **Photos.** They need a way for binary data into views. The contract can grow one.
- **Merging** the same person from two accounts. Both are shown, each with its account.
- **Collecting addresses by itself.** Nobody becomes a contact by writing a message.

### Providers

- JMAP accounts use JMAP for Contacts ([RFC 9610](https://www.rfc-editor.org/rfc/rfc9610.html)).
- Outlook uses the contacts of Microsoft Graph.
- Accounts over IMAP use CardDAV
  ([ADR 24](0024-the-imap-provider-serves-calendars-tasks-and-contacts-over-dav.md)).

### Contacts while writing

`mail.people` also finds contacts, and puts them before addresses known only from mail. **It does so only
for add-ons with `contacts:read`**: contacts tell more than the mail an add-on may already see. Mail asks
for this permission in its update. Who declines keeps today's suggestions.

The search finds contacts too, and opens them in the contacts view.

### The view

A new add-on, `dockpost.contacts`, provides `contacts.view`: a list with a search, one contact beside it,
and "Write a message". It installs from the store like the others and is not part of the first setup.

## Consequences

- Outlook accounts need one more permission from Microsoft, `Contacts.ReadWrite`. For accounts added
  before, Dockpost offers to sign in again, without removing the account.
- The contract covers what most people keep, not all of vCard.
- Other add-ons can build on contacts, such as one for birthdays.
- The `contacts.store` contract is frozen from its first release, so a mistake in its fields stays until
  2.0.

## Alternatives

- **The whole of JSContact in the contract.** Nothing would be left out, but every view and provider would
  have to know dozens of fields, and Outlook has no place for many of them.
- **Contacts on the device only.** No provider would need work, but other devices would not have them.
