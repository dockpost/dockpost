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
- **Own repositories by 1.0.** Until then the core, the SDK, the project's
  add-ons and the registry stay in `dockpost/dockpost`: per-add-on tags already
  give each add-on its own release, and while the contracts still move, a
  contract change stays one pull request. By 1.0 at the latest, earlier once
  releasing on their own (#94) and installing from the registry (#97) work, each
  of the project's add-ons moves to a repository of its own (#100), views first.
  That proves the published SDK and contracts are enough, which outside authors
  rely on, and lets an add-on gain maintainers of its own. The core, the SDK,
  the registry and the examples stay together.

## Consequences

- The first start downloads the chosen add-ons; the app binary gets smaller.
- The add-ons a user chose update without an app release, and the app updates
  without touching them. The versioning policy
  ([docs/addons/versioning.md](../addons/versioning.md)) is what keeps them
  compatible.
- Development and the test suites install the add-ons from local packages
  instead of embedding them (#97); once the add-ons have moved out (#100), the
  end-to-end suite installs pinned released versions.
- Each add-on repository needs its own CI, and the providers an integration test
  against their server; the signing key is set as a secret in each.
- The project's add-ons go through the same packaging, signing and consent as
  outside ones, so any friction there hits the project first.
- A compromise of the project's author key affects all of its add-ons; the key
  lives only in the release workflow's secrets and is revoked like any other
  (ADR 7).
