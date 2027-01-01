# Versioning

From 1.0, an add-on written against a contract keeps working in every later Dockpost
with the same major version of that contract. This page says what each contract
covers, what counts as a breaking change, and how new features arrive.

## The contracts

| Contract | Version | Covers |
|---|---|---|
| `mail.store` | 1.14.0 | What views get for mail: the SDK's `mail` calls, the `mail.synced` event, and the permissions that guard them. 1.1 brought `mail.sync()`, `loadRemote` in `mail.message()` and `html` in `OutgoingMessage`; 1.2 brought `mail.attachments()` and `mail.saveAttachment()`; 1.3 brought `mail.attach()`, `mail.detach()` and `files` in `Draft`; 1.4 brought `mail.recipients()`, `mail.content()`, `mail.remove()`, attaching an email's files, `firstSync` in `Account` and the `mail.progress` event; 1.5 brought `sendAt` in `mail.send()`, taking back and sending now what is held back, `mail.canUnsubscribe()`, `mail.unsubscribe()` and attaching dropped `File`s; 1.6 brought `mail.people()`, `senderName` and `signature` in `Account`, and attaching from `"drop"`; 1.7 brought `conversations` in `mail.emails()`; 1.8 brought `mail.editDraft()`, `keepOnServer` in `mail.discardDraft()` and `embedded` in `Attachment`; 1.9 brought `mail.print()`, `mail.createFolder()`, `mail.updateFolder()`, `mail.removeFolder()`, `mail.rules()`, `mail.saveRule()`, `mail.removeRule()` and `features` in `Account`; 1.10 brought `mail.mark()`, `mail.openAttachment()` and `opens` in `Attachment`; 1.11 brought `mail.move()`, `mail.snooze()`, `mail.unsnooze()`, `mail.newsletters()` with its event, `snoozedUntil` in `Email`, the role `snoozed`, `dark` in `mail.message()` and contacts in `mail.people()`; 1.12 brought `mail.source()`, `mail.saveMessage()` and `source` in `features`; 1.13 brought `mail.invitation()` and `mail.answerInvitation()`; 1.14 brought `answers` in `mail.invitation()`. A view states the versions it needs in `requires`. |
| `calendar.store` | 1.2.0 | The same for calendars: the `calendar` calls and the `calendar.synced` event. 1.1 brought `reminders` in `Calendar`, `CalendarEvent` and `EventDetails`; 1.2 brought `guests` in all three, `organizer` and `isOrganizer` in `CalendarEvent`, and the permission `calendar:invite` ([ADR 32](../decisions/0032-the-server-invites-guests-and-dockpost-only-where-it-does-not.md)). |
| `tasks.store` | 1.0.0 | The same for tasks: the `tasks` calls and the `tasks.synced` event. |
| `contacts.store` | 1.0.0 | The same for contacts: the `contacts` calls and the `contacts.synced` event ([ADR 25](../decisions/0025-contacts-are-a-contract-of-their-own.md)). |
| `@dockpost/sdk` | 1.17.0 | Everything else a view uses: `connect`, `language`, `storage`, `shell`, `actions`, the other events, the design tokens, `DockpostError` and its codes, and the sandbox. The npm packages `@dockpost/sdk` and `@dockpost/components` carry this version; a package patch release such as 1.0.1 changes no contract. |
| `dockpost:provider` | 1.15.0 | The provider interface in [`wit/provider.wit`](../../wit/provider.wit): its worlds, the interfaces the core provides (`http`, `connections`, `database`) and those a provider exports. 1.1 brought `mail-html` ([ADR 11](../decisions/0011-html-messages-reach-providers-through-a-new-interface.md)), 1.2 `mail-attachments` ([ADR 12](../decisions/0012-the-core-downloads-attachments-providers-name.md)), 1.3 `mail-files` ([ADR 13](../decisions/0013-the-core-sends-files-in-steps-providers-name.md)), 1.4 `mail-recipients`, 1.5 `mail-headers`, 1.6 `mail-bodies` and `mail-search` ([ADR 17](../decisions/0017-the-device-holds-the-whole-list-and-recent-messages.md)), 1.7 `mail-embedded` ([ADR 18](../decisions/0018-images-inside-a-message-load-from-its-own-address.md)), 1.8 `mail-folders` and `mail-rules` ([ADR 20](../decisions/0020-rules-run-on-the-server-and-foreign-ones-stay.md)), 1.9 `connections`, `mail-attachment-data`, `mail-watch` and an empty `url` in `mail-attachments` ([ADR 21](../decisions/0021-imap-providers-speak-over-connections-the-core-signs-in.md)), 1.10 `calendar-reminders` ([ADR 23](../decisions/0023-dockpost-reminds-of-events-itself.md)), 1.11 `servers` ([ADR 24](../decisions/0024-the-imap-provider-serves-calendars-tasks-and-contacts-over-dav.md)), `contacts-store` ([ADR 25](../decisions/0025-contacts-are-a-contract-of-their-own.md)) and `mail-headers-many` ([ADR 27](../decisions/0027-the-core-lists-newsletters-from-one-message-per-sender.md)). 1.12 lets `connections` reach servers named in the manifest's `[contributes.account.oauth.connections]` ([ADR 29](../decisions/0029-outlook-accounts-hear-of-mail-over-imap-and-read-it-over-graph.md)), 1.13 brought `mail-find` and `mail-source` ([ADR 30](../decisions/0030-a-search-can-name-sender-folder-and-date.md)), 1.14 `mail-invitations`, `mail-answers` and `calendar-files` ([ADR 31](../decisions/0031-invitations-are-answered-in-the-message-and-only-on-a-click.md)), and 1.15 `calendar-guests` and `mail-meetings` ([ADR 32](../decisions/0032-the-server-invites-guests-and-dockpost-only-where-it-does-not.md)). Since 1.9, a manifest can require it as `dockpost.provider`. |
| `addon.toml` | the app's | The manifest format and the permission names. |
| `dockpost-model`, `dockpost-jmap` | 0.2.0 | Rust libraries on crates.io that providers may build on: the mail model and a sans-IO JMAP client. Both carry the same version and follow Cargo's semver, under which a 0.x minor release such as 0.2.0 may break. They are not a contract with the app: a provider's component carries what it uses. |

Dockpost refuses an add-on whose `requires` names a contract or a version range it
does not serve, and the registry offers each Dockpost the newest version it can run
(since 0.5; 0.3 and 0.4 always offer the newest). A provider's contract version is in its component, which names the
`dockpost:provider` version it was built against. One that cannot do without something added since
1.9 also says so in `requires`, such as `"dockpost.provider ^1.9"`, so that an older Dockpost is
not offered it.

## Breaking changes

A breaking change raises the major version. For each contract, breaking means:

- **Store contracts and the SDK:** removing or renaming a call, event, field, design
  token or error code; changing a type or what a value means; making something
  optional required; asking a stronger permission for an existing call.
- **The provider interface:** any change to an existing function or type. The component
  model checks types exactly, so even one new field in a record or one new case in a
  variant breaks every component built before it.
- **The manifest:** removing or renaming a field or a permission, or refusing a value
  that was accepted.

## How new features arrive

New features arrive in minor versions, in ways that leave existing add-ons working:

- **Views:** new calls, new events, new optional parameters, and new fields in what
  calls return. A view ignores fields and events it does not know. A string with a fixed
  set of values, such as a mailbox `role`, may gain values: treat one you do not know
  like `null`.
- **Providers:** new functions in the interfaces the core provides, such as a binary
  body in `http`. New things a provider serves arrive as new interfaces it may export,
  in new worlds; the core asks only components that export them. Existing interfaces
  and records never change.
- **Manifest:** new optional fields and new permissions. An older Dockpost refuses a
  manifest with a field it does not know, so an add-on that uses one also requires the
  contract version that brought it.

A view that uses something added in a minor version requires that version, such as
`"calendar.store ^1.2"`, so an older Dockpost refuses it instead of failing at run time.

## Deprecation

A part that is to go away is marked deprecated in these docs, in the SDK's types and in
`provider.wit`, and keeps working until the next major version. A major release lists
everything it removes.
