#!/usr/bin/env bash
# Starts throwaway Dovecot servers for the IMAP provider's tests: a current one on port 2143, and
# on 3143 one that knows few extensions and keeps every folder inside the inbox. Any user gets in
# with the password dockpost-test. Neither has TLS.
set -euo pipefail

IMAGE=dovecot/dovecot:2.4.4@sha256:723e3392fe16c6fad8ddc605ea767cc01b4bad9cd9f13eb1dbac15e79c89b2d4

start() {
  local name=$1 port=$2
  docker rm -fv "$name" >/dev/null 2>&1 || true
  docker create --name "$name" -p "127.0.0.1:$port:31143" \
    -e USER_PASSWORD='{PLAIN}dockpost-test' "$IMAGE" >/dev/null
  tar -c --owner=0 --group=0 --mode=0644 -C "$work" "$name.conf" | docker cp - "$name:/etc/dovecot/conf.d/"
  docker start "$name" >/dev/null
  for _ in $(seq 30); do
    if (exec 3<>"/dev/tcp/127.0.0.1/$port" && read -rt 1 line <&3 && [[ $line == "* OK"* ]]) 2>/dev/null; then
      return
    fi
    sleep 1
  done
  docker logs "$name"
  echo "Dovecot did not come up" >&2
  exit 1
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cat > "$work/dockpost-dovecot.conf" <<CONF
auth_allow_cleartext = yes
CONF
cat > "$work/dockpost-dovecot-old.conf" <<CONF
auth_allow_cleartext = yes
imap4rev2_enable = no
mail_utf8_extensions = no
imap_capability = IMAP4rev1 IDLE LITERAL+ UIDPLUS
namespace inbox {
  prefix = INBOX/
  separator = /
}
CONF
start dockpost-dovecot 2143 &
start dockpost-dovecot-old 3143 &
wait -n
wait -n
