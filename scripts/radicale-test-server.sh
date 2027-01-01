#!/usr/bin/env bash
# Starts a throwaway Radicale on http://localhost:5232, a server for calendars and contacts without
# mail. jane gets in with the password dockpost-test and has one calendar and one address book.
# jane@example.com has a calendar too, for an account with mail at another server.
set -euo pipefail

IMAGE=tomsquest/docker-radicale:3.9.4.0@sha256:561e42aa1fd9b5c1b96f8f8066aacb717a24ae4743142e5d24627f2506d8c5c5
NAME=dockpost-radicale
URL=http://localhost:5232

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cat > "$work/config" <<CONF
[server]
hosts = 0.0.0.0:5232
[auth]
type = htpasswd
htpasswd_filename = /config/users
htpasswd_encryption = plain
delay = 0
[storage]
filesystem_folder = /data/collections
CONF
printf '%s:dockpost-test\n' jane jane@example.com > "$work/users"

docker rm -fv "$NAME" >/dev/null 2>&1 || true
docker create --name "$NAME" -p 127.0.0.1:5232:5232 "$IMAGE" >/dev/null
tar -c --owner=0 --group=0 --mode=0644 -C "$work" config users | docker cp - "$NAME:/config/"
docker start "$NAME" >/dev/null
for _ in $(seq 30); do
  curl -fs -o /dev/null "$URL/.web/" && break
  sleep 1
done

make() {
  curl -fsS -u "$4:dockpost-test" -X MKCOL "$URL/$4/$1/" -H 'Content-Type: application/xml' --data \
    "<mkcol xmlns='DAV:' xmlns:C='urn:ietf:params:xml:ns:caldav' xmlns:A='urn:ietf:params:xml:ns:carddav'><set><prop><displayname>$2</displayname><resourcetype><collection/><$3/></resourcetype></prop></set></mkcol>"
}
if ! { make calendar Calendar C:calendar jane && make people People A:addressbook jane \
  && make calendar Calendar C:calendar jane@example.com; }; then
  docker logs "$NAME"
  echo "Radicale did not come up" >&2
  exit 1
fi
