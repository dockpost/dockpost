# 20. Rules run on the server, and foreign ones stay

- Status: accepted
- Date: 2026-12-29

## Context

Other mail clients sort incoming mail by rules
([#203](https://github.com/dockpost/dockpost/issues/203)). Rules in the client work only while it
runs, and each device would need them. Servers have their own: Sieve scripts over JMAP (RFC 9661),
message rules at Outlook.com. Both can say far more than a simple form shows, and people may have
written some elsewhere already.

## Decision

**The server runs the rules.** Providers offer them through the optional `mail-rules` interface;
without it an account has none. Dockpost keeps no copy: it asks the server each time.

**A rule is what every server can do.** It looks for texts in the sender, the recipients and the
subject, moves the email and marks it as read. The first rule that fits is the last. Setting a
star is not among the actions, because Outlook.com's rules cannot do it.

**What Dockpost cannot show, it leaves alone.** The provider only says that there are other rules.
With Sieve, where one script is active at a time, Dockpost's rules live in a script of their own
that includes the one that was active before.

**Folders follow the same way, through `mail-folders`.** Deleting a folder moves it into the trash;
only one that is there already goes for good. Both change the server at once instead of waiting in
the outbox: a folder that does not exist yet could not take the mail that follows.

## Consequences

- Rules and folders need a connection, unlike moving and flagging mail.
- A rule works on mail that arrives after it was saved, not on what is there.
- An Outlook.com account that was added before needs a new sign-in for rules: they need a
  permission of their own.
