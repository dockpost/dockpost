# 14. The registry holds what the store shows

- Status: accepted
- Date: 2026-12-27

## Context

The add-ons dialog was a narrow list of names. An add-on store needs more to go on: an
icon, a picture, what an add-on is good for and what a new version changes. That
information has to come from somewhere the app can trust, and looking at an add-on must
not tell its author who is looking.

Two sources were open: the packages themselves, which would have to be downloaded before
they can be shown, or the author's own server, which would see every visitor.

## Decision

**The registry's index carries the store page.** A listing may name its `author`,
`category` (`view` or `account`), `icon`, `color`, `highlights` and `screenshots`, and a
version its `changes`. All of them are optional, reviewed in the pull request that lists
the add-on, and described in [`registry/README.md`](../../registry/README.md).

- **Icons are inline SVG**, at most 4 KiB, drawn as a white silhouette on the add-on's
  colour. The list shows them without a request per add-on.
- **Screenshots are PNG files in `registry/v2/media/`**, at most 512 KiB each. The core
  fetches one only when its page is open, only if the index lists it, and only from the
  registry; the shell's CSP still allows no images from elsewhere.
- **Permissions stay out of it.** What an add-on may do comes from its manifest, which
  the registry's CI and the app compare with the package (ADR 7). Nothing on a store page
  grants or hides anything.
- **A package from a file shows none of its listing.** It may use any listed id, so its
  question shows only its own title, key and permissions.
- **`changes` may be edited later**, like `verified`; everything else about a published
  version stays fixed.

**The store is a view of the shell**, not a dialog: a list with search on the left, the
add-on's page on the right. Updates are counted on its icon in the rail. For that,
Dockpost reads the index once at start, unless looking for updates is turned off.
"Update all" installs what asks for nothing new and asks about the rest.

## Consequences

- Dockpost 0.3 to 0.6 ignore the new fields. `registry/index.json`, for 0.2, leaves them
  out.
- Screenshots add to this repository's size. If that becomes a burden, the registry moves
  to a repository of its own, as ADR 7 allows.
- Texts in the index are in English only.
