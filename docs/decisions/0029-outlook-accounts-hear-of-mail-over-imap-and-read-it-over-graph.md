# 29. Outlook accounts hear of mail over IMAP and read it over Graph

- Status: accepted
- Date: 2026-12-31

## Context

New mail in an Outlook.com account takes up to a minute to show
([#256](https://github.com/dockpost/dockpost/issues/256)). Microsoft Graph announces changes through
webhooks only, which need a public address. A relay with one would see when users get mail.

Outlook.com also speaks IMAP, whose `IDLE` tells of new mail over a connection the client opens. We
tried that on 2026-12-31 with one personal account and Dockpost's own app registration:

| Question | Result |
|---|---|
| Does one sign-in cover Graph and IMAP? | Yes: one consent page, and the refresh token gets an access token for each |
| Must the user switch IMAP on? | Not for this account |
| How soon does `IDLE` tell? | 0.8 to 2.8 seconds after sending, in three rounds |
| Does Graph have the message by then? | No: 2.8 to 4.8 seconds after sending, so up to 4 seconds later |
| How long does the server keep the connection? | Not known: the test ended before it had an answer |

Three things are missing. The core signs in to IMAP with a password only
([ADR 21](0021-imap-providers-speak-over-connections-the-core-signs-in.md)), an account signed in to in the
browser has no server but its own, and an access token from Microsoft is good for one service.

## Decision

**The Outlook provider listens over IMAP and does everything else over Graph.** It exports
`mail-watch`, as the IMAP provider does. IDs, folders, rules, calendars and contacts do not change.

### The manifest names the server and what to ask for

```toml
[contributes.account.oauth.connections.imap]
server = "imaps://outlook.office365.com"
scopes = ["https://outlook.office.com/IMAP.AccessAsUser.All"]
```

- **The sign-in asks for these scopes too**, on the same consent page.
- **The core gets a token of its own for the connection** from the refresh token and signs in with
  `XOAUTH2`. That token stays in memory. The provider sees neither, as before.
- **The token goes to this server only.** Its host must be in the manifest's `network`, so the user has
  agreed to it, and it needs TLS from the first byte.

This raises `dockpost.provider` to 1.12, so that an older Dockpost does not take such a provider.

### The provider knows that Graph is late

After `IDLE` tells of a change, `wait` returns `changed` at once and again after 3 and after 10 seconds.
The delay belongs to Microsoft's service, so the core and other providers know nothing of it.

### Without the connection, all is as before

- If the connection breaks, the provider opens a new one at once and reports `changed`, as mail may have
  come in between. How long Microsoft keeps one open therefore does not matter much.
- If it cannot be opened, or breaks again within a minute, `wait` returns `unsupported`, not an error: mail
  still arrives, only later.
- After `unsupported`, the core looks for mail every minute, as for providers without push. So far it was
  every five minutes. After five minutes it asks the provider again, so a connection that failed once
  comes back on its own.

### Accounts from before are not pushed to sign in again

They lack the new permission. The core notes with the credentials which connections the user agreed to,
and does not try the others. Accounts then offers the new sign-in and says what it brings. No view shows
a notice for it, since nothing is missing there.

## Consequences

- New mail shows about 3 to 5 seconds after it was sent, instead of up to a minute.
- Microsoft's consent page also lists access to mail over IMAP, and Microsoft sends its message about new
  access once more.
- One more connection stays open per Outlook account. Only the inbox is watched, as in ADR 21; other
  folders, calendars and tasks wait for the sync every five minutes.
- Each change makes three syncs instead of one.
- If Microsoft ends IMAP for personal accounts, they fall back to a look every minute.
- Signing in to Gmail with Google ([#230](https://github.com/dockpost/dockpost/issues/230)) can use the same
  part of the manifest and `XOAUTH2`.

## Alternatives

- **Look more often**, such as every ten seconds. It needs no new permission, but costs each user thousands
  of requests a day and is still slower.
- **A relay for Graph's webhooks.** It would see when each user gets mail, and somebody has to run it.
- **IMAP for all of the account's mail.** IDs would change for everyone, and rules would be gone.
