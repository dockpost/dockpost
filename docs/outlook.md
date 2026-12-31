# Outlook.com app registration

Personal Outlook.com accounts sign in through Microsoft's own page. Microsoft
issues tokens only to registered apps, so the project registers one app in
Microsoft Entra ID, and every Dockpost installation uses it. Users register
nothing: they enter their address, sign in at Microsoft and consent once.

The app's client ID is in the Graph provider's `addon.toml`, in
[dockpost/dockoutlook](https://github.com/dockpost/dockoutlook). It is
not a secret: Dockpost is a public client and proves each sign-in with PKCE,
not with a client secret.

## The registration

| Setting | Value |
| --- | --- |
| Supported account types | Personal Microsoft accounts only (`consumers` authority) |
| Platform | Mobile and desktop applications (public client) |
| Redirect URI | `http://127.0.0.1/callback` |
| Delegated Graph permissions | `User.Read`, `Mail.ReadWrite`, `Mail.Send`, `MailboxSettings.ReadWrite`, `Calendars.ReadWrite`, `Tasks.ReadWrite`, `Contacts.ReadWrite`, `offline_access` |
| Delegated Office 365 Exchange Online permission | `IMAP.AccessAsUser.All`, asked for at sign-in |
| Client secret or certificate | None |

Dockpost receives the browser's redirect on `http://127.0.0.1:<random
port>/callback`. Microsoft ignores the port of a loopback redirect URI, but the
path must match. If the portal refuses the `http` address, add it in the app's
manifest under `replyUrlsWithType` with `"type": "InstalledClient"`.

`User.Read` lets the provider read the account's ID and address from `/me`;
`offline_access` brings a refresh token, so the account keeps syncing without
signing in again. `IMAP.AccessAsUser.All` lets Dockpost hear of new mail within
seconds; mail is still read over Graph
([ADR 29](decisions/0029-outlook-accounts-hear-of-mail-over-imap-and-read-it-over-graph.md)).
An account added before a scope joined the list keeps its
old consent. Sign in again, in the view that lacks something or under Accounts,
asks for the new one, to use what the
scope brings, such as calendars, tasks, contacts or rules for incoming mail
(`MailboxSettings.ReadWrite`).

## Registering your own

A fork that ships under another name should register its own app with the
settings above and put its client ID into the provider's manifest. A
Microsoft account needs a directory (tenant) before it can register apps; a
free Azure account creates one.
