#!/bin/sh
# Where the programs come from: ci/live/tools.sh SOURCE:IMAGE, or mariadb:IMAGE for one that
# is compiled. Needs a static drain.
. "$(dirname "$0")/common.sh"
what=${1%%:*} image=${1#*:}
LABEL="tools $1"
name="tools-$what-$(echo "$image" | tr -c 'a-z0-9\n' -)"
if [ "$what" = mariadb ]; then
  start "$name" -p 127.0.0.1::3306 -e MARIADB_ROOT_PASSWORD=x mariadb:11.8
  until_ok 60 docker exec "$CONTAINER" mariadb -h 127.0.0.1 -uroot -px -e 'select 1'
  docker exec "$CONTAINER" mariadb -uroot -px -e "CREATE DATABASE shop; CREATE TABLE shop.t SELECT 7 AS seven;
    INSTALL SONAME 'auth_ed25519'; CREATE USER ed IDENTIFIED VIA ed25519 USING PASSWORD('x'); GRANT ALL ON *.* TO ed"
  U="mariadb://ed:x@127.0.0.1:$(port 3306)/shop"
else
  start "$name" -p 127.0.0.1::5432 -e POSTGRES_PASSWORD=x postgres:16-alpine
  until_ok 60 docker exec "$CONTAINER" psql -h 127.0.0.1 -U postgres -c 'select 1'
  U="postgres://postgres:x@localhost:$(port 5432)/postgres"
  docker exec "$CONTAINER" psql -U postgres -qc 'CREATE TABLE t AS SELECT 7 AS seven'
fi
case $what in
docker) works "$what" "$DRAIN" dump "$U" "$WORK/x.sql" --tools docker -v ;;
*)
  case $what-$image in
  build-alpine*) before="apk add -q build-base bison flex perl openssl-dev linux-headers" ;;
  mariadb-*) before="apt-get -qq update && apt-get -qq install -y cmake g++ make bison libssl-dev libncurses-dev perl >/dev/null 2>&1" what=build ;;
  build-*) before="apt-get -qq update && apt-get -qq install -y gcc make bison flex perl libssl-dev >/dev/null 2>&1" ;;
  system-*) before="apt-get -qq update && apt-get -qq install -y postgresql-client >/dev/null 2>&1" ;;
  *) before=true ;;
  esac
  works "$what" docker run --rm --network host -v "$DRAIN:/bin/drain:ro" -v "$WORK:/out" "$image" \
    sh -c "$before && drain dump '$U' /out/x.sql --tools $what -v"
  ;;
esac
grep '^drain: ' "$WORK/out" | sed 's/^/      /'
grep -qE '^7$|^\(?7\)|VALUES \(7\)' "$WORK/x.sql" && ok "the dump is there" || bad "no dump"
finish
