#!/bin/sh
# Where the programs come from: ci/live/tools.sh SOURCE:IMAGE. Needs a static drain.
. "$(dirname "$0")/common.sh"
what=${1%%:*} image=${1#*:}
LABEL="tools $1"
start "tools-$what-$(echo "$image" | tr -c 'a-z0-9\n' -)" -p 127.0.0.1::5432 -e POSTGRES_PASSWORD=x postgres:16-alpine
until_ok 60 docker exec "$CONTAINER" psql -h 127.0.0.1 -U postgres -c 'select 1'
U="postgres://postgres:x@localhost:$(port 5432)/postgres"
docker exec "$CONTAINER" psql -U postgres -qc 'CREATE TABLE t AS SELECT 7 AS seven'
case $what in
docker) works "$what" "$DRAIN" dump "$U" "$WORK/x.sql" --tools docker -v ;;
*)
  case $what-$image in
  build-alpine*) before="apk add -q build-base bison flex perl openssl-dev linux-headers" ;;
  build-*) before="apt-get -qq update && apt-get -qq install -y gcc make bison flex perl libssl-dev >/dev/null 2>&1" ;;
  system-*) before="apt-get -qq update && apt-get -qq install -y postgresql-client >/dev/null 2>&1" ;;
  *) before=true ;;
  esac
  works "$what" docker run --rm --network host -v "$DRAIN:/bin/drain:ro" -v "$WORK:/out" "$image" \
    sh -c "$before && drain dump '$U' /out/x.sql --tools $what -v"
  ;;
esac
grep '^drain: ' "$WORK/out" | sed 's/^/      /'
grep -q '^7$' "$WORK/x.sql" && ok "the dump is there" || bad "no dump"
finish
