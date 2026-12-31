# 27. The core lists newsletters from one message per sender

- Status: accepted
- Date: 2026-12-31

## Context

An overview of newsletters ([#233](https://github.com/dockpost/dockpost/issues/233)) needs to know, for
every sender, whether their mail offers to unsubscribe. That is in the `List-Unsubscribe` header, which
the device does not have: today the core asks the server for it, one message at a time
([ADR 15](0015-the-core-holds-messages-back-itself.md)). For a whole mailbox that would be thousands of
requests.

## Decision

**The core looks at the newest message of each sender only**, and keeps the answer.

- Asked are senders from the last twelve months who wrote at least twice, and whom the user never wrote
  to. Their messages are counted on the device
  ([ADR 17](0017-the-device-holds-the-whole-list-and-recent-messages.md)).
- **An optional provider interface, `mail-headers-many`** (`dockpost:provider` 1.11), hands out the
  headers of up to 100 messages in one call. Without it the core asks one by one, a few at a time.
- An answer is kept until a newer message from the sender arrives, and is then asked for again when the
  overview is opened, not with every sync.

`mail.store` 1.11 offers this to views:

- `mail.newsletters()`: each sender with address, name, account, number of messages, the date of the last
  one, and a message to unsubscribe with. The first call answers with what is known and an event follows
  as more is found.
- `mail.unsubscribe()` stays as it is, with the same question to the user before.
- `mail.move()`: moves many messages at once, as `mail.mark()` sets flags, so that the mail of a sender
  can be archived or deleted in one go.

**The view is an add-on of its own**, `dockpost.newsletters`. It keeps in its own storage what the user
unsubscribed from and when, and shows who writes nevertheless. Senders may take some days, so it says so
only after ten.

## Consequences

- A mailbox with 300 such senders takes three calls instead of thousands.
- A sender whose newest message has no such header is missing, such as a shop whose last message was an
  invoice. That is right more often than wrong: unsubscribing from invoices is not offered.
- A sender who uses a new address for every message is not recognised as one.
- Nothing goes to a sender before the user unsubscribes. The overview asks the user's own server only.
- `mail.move()` also makes the Mail add-on's bulk actions faster.

## Alternatives

- **Every message's headers with the sync.** Complete, but it makes each sync larger for something few
  people open.
- **A search for the header on the server.** JMAP and IMAP have one, but we know of none in Microsoft
  Graph, and the messages it finds would still have to be counted by sender.
