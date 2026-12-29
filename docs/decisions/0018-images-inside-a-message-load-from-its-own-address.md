# 18. Images inside a message load from its own address

- Status: accepted
- Date: 2026-12-29

## Context

Many messages carry their pictures with them, such as a logo in a signature, and name them in
the text by content ID (`<img src="cid:…">`). Dockpost dropped such images from the text and
listed them as attachments instead
([#197](https://github.com/dockpost/dockpost/issues/197)).

Writing the images into the page as `data:` URLs would hold the whole message back until the
last of them has arrived, and keep them all in memory as text.

## Decision

**The provider says which file has which content ID** (`mail-embedded`, since
`dockpost:provider` 1.7). An interface of its own leaves `mail-attachments` as it is, since even
one new field in its record would break every provider built before.

**The core rewrites `cid:` to an address below the page's own**, `<token>/<content ID>`. The page
shows at once; the webview then asks for each image, and the core downloads it with the account's
credentials, up to 20 MB. The page's Content-Security-Policy allows images from below its own
token only, so a message can reach neither another message's images nor the address that links
go to.

**Views learn which attachments the text shows** (`embedded` in `mail.attachments()`), and may
leave them out of their list.

## Consequences

- An embedded image is part of the message and tells the sender nothing, so it shows without
  asking, unlike remote images.
- The images come from the server each time a message opens. Offline, their place stays empty.
- An answer quotes the text without the images; a forwarded message takes them along as files.
- With a provider from before 1.7, embedded images are missing and listed as attachments, as before.
