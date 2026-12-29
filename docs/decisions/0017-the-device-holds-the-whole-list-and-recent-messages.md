# 17. The device holds the whole list and recent messages

- Status: accepted
- Date: 2026-12-29

## Context

The first sync brought the newest 500 emails from a JMAP server and 90 days from
Outlook.com, and nothing ever brought the rest
([#193](https://github.com/dockpost/dockpost/issues/193)). Bodies came from the server each
time a message was opened ([#195](https://github.com/dockpost/dockpost/issues/195)), so the
search could not look into them ([#194](https://github.com/dockpost/dockpost/issues/194)).

Loading older mail when the user scrolls to the end would need a new call in the provider
contract, a place to remember how far each folder reaches, and an answer to what a search or
a conversation shows while half of it is missing. Outlook.com's date-filtered delta also never
reports changes to older messages, so they would go stale.

## Decision

**Providers sync every email's summary**, newest first, over as many rounds as it takes. The
contract already allows it: `more` asks for another round, and `states` remembers how far it
got, across restarts too. News comes with every round, so new mail does not wait for old. After
the first rounds calendars and tasks get their turn before the rest of the mail.

**The core keeps the bodies of recent mail**: it fetches those of the last 30 days ahead,
except for drafts, junk and the trash, and keeps what the user opened. A body is forgotten 90
days after it was stored. Providers hand out 20 at a time (`mail-bodies`, since 1.6).

**The search looks at both sides.** The device answers at once, from every summary and the
bodies it has. The server then adds what only it can find (`mail-search`, since 1.6), below
the results already shown. Without a connection the search says that it covers this device only.

## Consequences

- Lists, conversations and suggested addresses are complete, and scrolling needs no connection.
- A summary takes about 700 bytes. With 50,000 of them, the cache was about 33 MB, and a list
  or a search took about 0.1 seconds, without a search index.
- The first sync of a large account takes minutes, during which mail can already be read.
- Attachments, and who got a copy of a message, still come from the server.
- Providers from before 1.6 work as before: without bodies ahead and without server search.
