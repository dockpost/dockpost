#!/usr/bin/env bash
# Tests the IMAP provider with mailboxes at real providers: scripts/test-mailbox.sh <address>...
# Use mailboxes made for this. Their passwords come from the keychain, where this puts one:
#   secret-tool store --label "Dockpost test mailbox" dockpost-test <address>
# The provider is taken from ../dockimap/dist, unless DOCKPOST_IMAP_DIST names another folder.
set -uo pipefail
cd "$(dirname "$0")/.."

[ $# -gt 0 ] || { echo "usage: $(basename "$0") <address>..." >&2; exit 1; }
export DOCKPOST_IMAP_DIST="${DOCKPOST_IMAP_DIST:-$PWD/../dockimap/dist}"

failed=0
for address in "$@"; do
  echo "== $address"
  if ! password=$(secret-tool lookup dockpost-test "$address"); then
    echo "no password in the keychain" >&2
    failed=1
    continue
  fi
  DOCKPOST_TEST_ADDRESS="$address" DOCKPOST_TEST_PASSWORD="$password" \
    cargo test -q --locked -p dockpost-core --test mailbox -- --ignored --nocapture || failed=1
done
exit $failed
