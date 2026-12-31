#!/bin/sh
# Backups in S3 and on another computer: ci/live/places.sh s3|bucket|ssh. Needs a static
# drain, and except for s3 a static dsync in $DSYNC. `bucket` uses the one named $BUCKET,
# with the keys in AWS_ACCESS_KEY_ID and so on, and removes what it has stored there.
. "$(dirname "$0")/common.sh"
LABEL="place $1"
W=/work
start "place-$1" -v "$DRAIN:/bin/drain:ro" -v "${DSYNC:-/dev/null}:/bin/dsync:ro" \
  -e AWS_ACCESS_KEY_ID -e AWS_SECRET_ACCESS_KEY -e AWS_ENDPOINT_URL -e AWS_REGION --tmpfs $W debian:trixie-slim sh -c '
  apt-get -qq update && apt-get -qq install -y ca-certificates python3-minimal libsqlite3-0 python3 openssh-server >/dev/null 2>&1
  mkdir -p /run/sshd ~/.ssh && ssh-keygen -q -t ed25519 -N "" -f ~/.ssh/id_ed25519 && cp ~/.ssh/id_ed25519.pub ~/.ssh/authorized_keys
  printf "Host far\n  HostName 127.0.0.1\n  StrictHostKeyChecking accept-new\n" >~/.ssh/config
  /usr/sbin/sshd && touch /ready && sleep 600'
C=$CONTAINER
in_c() { docker exec "$C" "$@"; }
until_ok 90 in_c test -e /ready
case $1 in
s3)
  start s3 --network "container:$C" -e ROOT_ACCESS_KEY=test -e ROOT_SECRET_KEY=testtest1 --tmpfs /data --entrypoint sh \
    versity/versitygw:latest -c 'mkdir -p /data/bucket && exec versitygw --port :9000 posix /data'
  place=s3://bucket/shop
  set -- --s3-endpoint http://127.0.0.1:9000 --s3-access-key test --s3-secret-key testtest1 --s3-region us-east-1
  until_ok 30 in_c python3 -c 'import socket; socket.create_connection(("127.0.0.1", 9000))'
  ;;
bucket)
  place=s3://$BUCKET/drain-test-$$ && set --
  trap 'docker exec "$C" sh -c "mkdir -p /none && dsync --delete /none/ $place/" || true; cleanup' EXIT
  ;;
ssh) place=root@far:/backups/shop && set -- ;;
esac
python() { docker exec -i "$C" python3 - "$@"; }
python <<'P'
import sqlite3, random
db = sqlite3.connect("/work/app.db"); r = random.Random(1)
db.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, x TEXT)")
db.executemany("INSERT INTO t(x) VALUES (?)", [(r.randbytes(60).hex(),) for i in range(40000)]); db.commit()
P
sum() { python "$1" <<'P'
import sqlite3, sys, hashlib
print(hashlib.sha256(repr(sqlite3.connect(sys.argv[1]).execute("SELECT * FROM t ORDER BY id").fetchall()).encode()).hexdigest())
P
}
before=$(sum $W/app.db)
run() { in_c drain "$@"; }
works "full" run backup $W/app.db $place "$@" --password secret
works "incremental" run backup $W/app.db $place "$@" --incremental --keep 2
works "again" run backup $W/app.db $place "$@" --incremental --keep 2
python <<'P'
import sqlite3
db = sqlite3.connect("/work/app.db"); db.execute("DELETE FROM t WHERE id > 39900"); db.commit()
P
works "a third one removes the first" run backup $W/app.db $place "$@" --incremental --keep 2
same "what is there" 3 "$(run list $place "$@" --json | grep -c '"event":"run"')"
works "verify" run verify $place "$@"
works "restore" run restore $place $W/r.db "$@"
same "the newest" "$(sum $W/app.db)" "$(sum $W/r.db)"
full=$(run list $place "$@" --json | grep '"mode":"full"' | sed 's/.*"id":"\([^"]*\)".*/\1/')
works "restore the full one" run restore "$place#$full" $W/f.db "$@" --password secret
same "the full one" "$before" "$(sum $W/f.db)"
run verify "$place#$full" "$@" --json | grep -q '"contents":false' && ok "without a password, only checksums" || bad "without a password, only checksums"
fails "no password" authentication in_c drain restore "$place#$full" $W/n.db "$@"
# From another computer, or without the cache, only the new pieces are sent too.
in_c rm -rf /root/.cache/drain
works "without the cache" run backup $W/app.db $place "$@" --incremental
size=$(run list $place "$@" --json | head -1 | sed 's/.*"stored":\([0-9]*\).*/\1/')
[ "$size" -lt 200000 ] && ok "sends $size bytes" || bad "sends $size bytes"
# 2.6 MB at 1 MB a second.
start=$(date +%s%N)
works "bwlimit" run backup $W/app.db $place/slow "$@" --compress none --bwlimit 1M
took=$((($(date +%s%N) - start) / 1000000))
[ $took -gt 2000 ] && ok "takes $took ms" || bad "takes $took ms"
finish
