#!/bin/sh
# Databases and places behind SSH: ci/live/ssh.sh -. Needs a static drain.
. "$(dirname "$0")/common.sh"
LABEL=ssh
start ssh-pg -e POSTGRES_PASSWORD=x postgres:16-alpine
PG=$CONTAINER
start ssh-redis redis:7 redis-server --save ''
RE=$CONTAINER
start ssh-my -e MYSQL_ROOT_PASSWORD=x mysql:8.4
MY=$CONTAINER
address() { docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$1"; }
start ssh -v "$DRAIN:/bin/drain:ro" -v "$DRAIN_CACHE:/root/.cache/drain" debian:trixie-slim sh -c '
  apt-get -qq update && apt-get -qq install -y openssh-server >/dev/null 2>&1
  mkdir -p /run/sshd ~/.ssh && ssh-keygen -q -t ed25519 -N "" -f ~/.ssh/id_ed25519 && cp ~/.ssh/id_ed25519.pub ~/.ssh/authorized_keys
  printf "Host far\n  HostName 127.0.0.1\n  StrictHostKeyChecking accept-new\n" >~/.ssh/config
  /usr/sbin/sshd && touch /ready && sleep 600'
until_ok 60 docker exec "$CONTAINER" test -e /ready
until_ok 60 docker exec "$PG" psql -h 127.0.0.1 -U postgres -c 'select 1'
until_ok 60 docker exec -e MYSQL_PWD=x "$MY" mysql -h127.0.0.1 -uroot -e 'select 1'
docker exec "$RE" redis-cli SET a b >/dev/null
docker exec "$PG" psql -U postgres -qc 'CREATE TABLE t AS SELECT 7 AS seven'
docker exec -e MYSQL_PWD=x "$MY" mysql -uroot -e 'CREATE DATABASE shop; CREATE TABLE shop.t AS SELECT 7 AS seven'
far() { docker exec "$CONTAINER" drain "$@"; }
works "postgres" far backup "postgres://postgres:x@$(address "$PG")/postgres" /b/pg --ssh far
works "postgres restore" far restore /b/pg "postgres://postgres:x@$(address "$PG")/again" --ssh far
same "the same" 7 "$(docker exec "$PG" psql -U postgres -At -d again -c 'SELECT * FROM t')"
works "redis" far backup "redis://$(address "$RE")" /b/re --ssh far
works "mysql" far backup "mysql://root:x@$(address "$MY")/shop" /b/my --ssh far
fails "no such host" connection far check "redis://$(address "$RE")" --ssh nowhere.invalid
fails "no such port" connection far check "redis://$(address "$RE"):1" --ssh far
finish
