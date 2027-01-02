#!/bin/sh
# Archives of the format drain in S3 and on another computer: ci/live/archive-places.sh s3|ssh.
# They are written without a temporary copy, and read in parts. Needs static drain and dsync
# like places.sh.
. "$(dirname "$0")/common.sh"
KIND=$1
LABEL="archive $1"
start "parts-pg-$1" -e POSTGRES_PASSWORD=x --shm-size 256m postgres:18-alpine -c fsync=off
PG=$CONTAINER
# A copy of the archive does not fit into /tmp, only the rows that are restored at once.
start "parts-$1" -v "$DRAIN:/bin/drain:ro" -v "${DSYNC:?}:/bin/dsync:ro" -v "$DRAIN_CACHE:/root/.cache/drain" \
  --tmpfs /tmp:size=72m --tmpfs /work debian:trixie-slim sh -c '
  apt-get -qq update && apt-get -qq install -y ca-certificates openssh-server python3-minimal procps >/dev/null 2>&1
  mkdir -p /run/sshd ~/.ssh && ssh-keygen -q -t ed25519 -N "" -f ~/.ssh/id_ed25519 && cp ~/.ssh/id_ed25519.pub ~/.ssh/authorized_keys
  printf "Host far\n  HostName 127.0.0.1\n  StrictHostKeyChecking accept-new\n" >~/.ssh/config
  /usr/sbin/sshd && touch /ready && sleep 900'
C=$CONTAINER
in_c() { docker exec "$C" "$@"; }
case $1 in
s3)
  start parts-store --network "container:$C" -e ROOT_ACCESS_KEY=test -e ROOT_SECRET_KEY=testtest1 --tmpfs /data --entrypoint sh \
    versity/versitygw:latest -c 'mkdir -p /data/bucket && exec versitygw --port :9000 posix /data'
  STORE=$CONTAINER
  place=s3://bucket/a+b
  set -- --s3-endpoint http://127.0.0.1:9000 --s3-access-key test --s3-secret-key testtest1 --s3-region us-east-1
  ;;
ssh) place=root@far:/backups/shop && set -- ;;
esac
until_ok 90 in_c test -e /ready
[ -z "${STORE:-}" ] || until_ok 30 in_c python3 -c 'import socket; socket.create_connection(("127.0.0.1", 9000))'
until_ok 60 docker exec "$PG" psql -h 127.0.0.1 -U postgres -c 'select 1'
sql() { docker exec -i "$PG" psql -U postgres -X -A -t -q -v ON_ERROR_STOP=1 "$@"; }
sql -c 'CREATE DATABASE one' -c 'CREATE DATABASE two'
sql -d one <<'SQL'
CREATE TABLE small(id int PRIMARY KEY, x text);
INSERT INTO small SELECT i, 'row ' || i FROM generate_series(1, 1000) i;
CREATE TABLE wide(id int PRIMARY KEY, a bytea, b text, c bytea);
INSERT INTO wide SELECT i, decode(repeat(md5(i::text), 1) || md5('a' || i) || md5('b' || i) || md5('c' || i), 'hex'), 'b' || i % 7,
  decode(md5('d' || i) || md5('e' || i) || md5('f' || i) || md5('g' || i), 'hex') FROM generate_series(1, 800000) i;
SQL
U="postgres://postgres:x@$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$PG")"
run() { in_c drain "$@"; }
# What goes through the loopback device is only what goes to the place and comes from there.
through() { in_c cat /sys/class/net/lo/statistics/rx_bytes; }
md5() { sql -d "$1" -c "SELECT md5(string_agg(t::text, ',' ORDER BY id)) FROM (SELECT $3 FROM $2) t"; }
fresh() { sql -c 'DROP DATABASE two WITH (FORCE)' -c 'CREATE DATABASE two'; }
little() { # WHAT BYTES BEFORE
  n=$(($(through) - $3))
  if [ $n -lt "$2" ]; then ok "$1: $n bytes went through the network"; else bad "$1: $n bytes went through the network"; fi
}

works "backup without room for a copy" run backup "$U/one" "$place" "$@" --format drain
size=$(run list "$place" "$@" --json | head -1 | sed 's/.*"stored":\([0-9]*\).*/\1/')
if [ "$size" -gt 90000000 ]; then ok "it has $size bytes"; else bad "it has $size bytes"; fi
if grep -q 'temporary copy' "$WORK/out"; then bad "needed a copy"; cat "$WORK/out"; fi
n=$(through)
works "a small table" run restore "$place" "$U/two" "$@" --table small
little "a small table" 2000000 "$n"
same "its rows" "$(md5 one small '*')" "$(md5 two small '*')"
n=$(through)
works "two columns" run restore "$place" "$U/two" "$@" --table wide --column id --column b
little "two columns" 5000000 "$n"
same "their values" "$(md5 one wide id,b)" "$(md5 two wide id,b)"
n=$(through)
works "export of a table" run export "$place" "$@" --table small --out /work/a.sql
little "export of a table" 2000000 "$n"
fresh
works "everything, without room for a copy" run restore "$place" "$U/two" "$@"
same "all rows" "$(md5 one wide '*')" "$(md5 two wide '*')"
works "verify" run verify "$place" "$@" --temp-dir /work

works "encrypted" run backup "$U/one" "$place" "$@" --format drain --password secret --keep 1
same "one is there" 1 "$(run list "$place" "$@" --json | grep -c '"event":"run"')"
fresh
n=$(through)
works "a small table of it" run restore "$place" "$U/two" "$@" --table small --password secret
little "a small table of an encrypted one" 2500000 "$n"
same "the rows of it" "$(md5 one small '*')" "$(md5 two small '*')"
works "to two places" run backup "$U/one" "$place/more" /work/also "$@" --format drain
same "the same in both" 1 "$(for p in "$place/more" /work/also; do run list "$p" "$@" --json | head -1 | sed 's/.*"stored":\([0-9]*\).*/\1/'; done | sort -u | wc -l)"
works "verify the other one" run verify /work/also --temp-dir /work
in_c rm -rf /work/also

# What is left of backups that did not end.
left() {
  case $KIND in
  # dsync takes one that it has not begun itself for dead only after an hour.
  s3) docker exec "$STORE" find /data -path '*multipart/*' -type d -mindepth 5 | wc -l ;;
  *) left_files "$@" ;;
  esac
}
left_files() { in_c dsync clean -n --older-than 0 "$place/cut/" "$@" --json 2>/dev/null | grep -c '"path"'; }
cut() { # SIGNAL SECONDS OPTION…
  in_c sh -c 'signal=$1 after=$2; shift 2; "$@" >/work/log 2>&1 & p=$!; sleep $after; kill -$signal $p; wait $p; echo $?' - "$@" 2>/dev/null
}
works "a first one" run backup "$U/one" "$place/cut" "$@" --format drain --table small
same "Ctrl-C" 130 "$(cut INT 5 drain backup "$U/one" "$place/cut" "$@" --format drain --bwlimit 6M)"
same "nothing of it stays" 0 "$(left "$@")"
same "timeout" 1 "$(cut INT 12 drain backup "$U/one" "$place/cut" "$@" --format drain --bwlimit 6M --timeout 5s)"
same "nothing of it stays" 0 "$(left "$@")"
same "kill -9" 137 "$(cut KILL 5 drain backup "$U/one" "$place/cut" "$@" --format drain --bwlimit 6M)"
if [ "$(left "$@")" -gt 0 ]; then ok "it leaves something"; else bad "it leaves something"; fi
works "the next one" run backup "$U/one" "$place/cut" "$@" --format drain --table small
same "only complete ones are listed" 2 "$(run list "$place/cut" "$@" --json | grep -c '"event":"run"')"

# The connection breaks in the middle, and comes back.
if [ "$KIND" = ssh ]; then
  (sleep 4; in_c pkill -f 'sshd-session: root@notty' || in_c pkill -f 'sshd: root@notty') >/dev/null 2>&1 &
  breaks=$!
  works "a backup over a broken connection" run backup "$U/one" "$place/broken" --format drain --bwlimit 10M
  if wait $breaks; then ok "it broke"; else bad "it broke"; fi
  works "it is whole" run verify "$place/broken" --temp-dir /work
fi
finish
