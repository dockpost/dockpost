# 28. Add-ons update on their own at start

- Status: accepted
- Date: 2026-12-31

## Context

Dockpost reads the registry's index at every start, but only counted the updates on the
store's icon. Fixes in an add-on reached people when they next opened the store. "Update
all" already installed updates that ask for nothing new without a question (ADR 14).

## Decision

**Right after the start, Dockpost installs the updates that ask for nothing new.** The
rule is the one for "Update all": new permissions, new hosts, another key or a missing
signature need the user's consent, so such an update waits in the store.

- **Only at start.** Later in a session, a changed view would come out of nowhere.
- **A view in use is not replaced.** Its page may hold a message being written, which the
  shell cannot see. Once the user has been in any view, updated views run their old page
  until the next start, and the notice says so.
- **On by default, with a setting of its own.** People who want to choose each version
  can turn it off and keep the look for new versions.
- **Dockpost itself still asks**, because its update restarts the app.

## Consequences

- A faulty version of an add-on reaches people sooner, and there is no way back to the one
  before. The remedy is a new version, which arrives the same way.
- Until the next start, a view's old page runs beside its provider's new version. Contracts
  only grow within a major version, so the old page keeps working.
- An app that runs for weeks in the tray updates its add-ons only when it starts again.
