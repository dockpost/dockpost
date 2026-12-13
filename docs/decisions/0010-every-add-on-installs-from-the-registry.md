# 10. Every add-on installs from the registry

- Status: accepted
- Date: 2026-12-13

## Context

Dockpost embeds its own add-ons when it is compiled: the Mail, Calendar and
Tasks views from `addons/`, and the JMAP and Graph providers from `crates/`.
They cannot be removed, and the first-run setup says they are "built in".

That contradicts what Dockpost wants to be: every feature beyond the core is an
add-on, and the user decides what is installed. Someone who only needs a
calendar on a JMAP server carries a mail view and a Graph provider they never
use, and an outside view or provider competes with ones that cannot be replaced.

[ADR 4](0004-accounts-are-sign-ins-served-by-provider-add-ons.md) already made
providers add-ons; only their delivery is still special. More kinds of sign-in
will come, including to services that are not mail at all.

The question was also raised whether to split the repository: one for the core,
one per add-on, one for the SDK.

## Decision

**Dockpost's own add-ons ship like everyone else's.** Views and providers alike
are signed packages, released from this repository and listed in the registry.
The app embeds none of them, and every add-on can be updated and removed.

- **Releases per add-on.** A tag such as `calendar-v0.3.0` builds, packs and
  signs that add-on with the project's author key and lists the new version in
  `registry/index.json` (#94). IDs starting with `dockpost.` stay reserved for
  these add-ons.
- **The registry recommends.** An add-on in the index can be marked
  `recommended`; only `dockpost.` add-ons may be (#95). Changing the
  recommendation needs no app release.
- **The first-run setup chooses.** Before the accounts step, it lists the
  recommended add-ons, each checked, and installs the ones left checked through
  the usual consent (#96). Leaving out the mail view or every provider is allowed,
  with a note.
- **Without a connection on the first start, the app starts empty.** A mail
  client is of no use offline before its first sync; the setup says so and
  offers to retry. Upgrades install the add-ons that used to be embedded, so
  nothing disappears (#97).
- **Sign-in flows stay in the core.** A provider declares which flow it uses
  (password, OAuth in the system browser) and never receives a credential
  (ADR 4). A service that needs a new kind of sign-in, such as an API key, a
  device code or a client certificate, gets that flow added to the core and the
  manifest. Providers grow freely as add-ons; flows grow rarely, with review.
- **One repository.** The core, the SDK, the project's add-ons and the registry
  stay in `dockpost/dockpost`. Per-add-on tags give each its own release without
  a repository of its own, the integration and end-to-end tests keep running
  app and add-ons together, and a contract change stays one pull request.
  Authors outside the project use the published SDK packages and keep their
  add-ons in their own repositories. An add-on moves to a repository of its own
  when it gets maintainers of its own.

## Consequences

- The first start downloads the chosen add-ons; the app binary gets smaller.
- The add-ons a user chose update without an app release, and the app updates
  without touching them. The versioning policy
  ([docs/addons/versioning.md](../addons/versioning.md)) is what keeps them
  compatible.
- Development and the test suites install the add-ons from local packages
  instead of embedding them (#97).
- The project's add-ons go through the same packaging, signing and consent as
  outside ones, so any friction there hits the project first.
- A compromise of the project's author key affects all of its add-ons; the key
  lives only in the release workflow's secrets and is revoked like any other
  (ADR 7).
