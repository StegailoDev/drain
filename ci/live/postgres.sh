#!/bin/sh
# ci/live/postgres.sh VERSION…
. "$(dirname "$0")/common.sh"

test_version() {
  LABEL="postgres $1"
  certificates "$WORK/tls"
  start "pg$1" -p 127.0.0.1::5432 -e POSTGRES_PASSWORD='p@ss/w:rd' -v "$WORK/tls:/tls:ro" \
    --entrypoint sh "postgres:$1-alpine" -c '
      echo "echo host replication all all trust >>\$PGDATA/pg_hba.conf" >/docker-entrypoint-initdb.d/r.sh
      cp /tls/server.key /key && chown postgres /key && chmod 600 /key
      exec docker-entrypoint.sh postgres -c ssl=on -c ssl_cert_file=/tls/server.crt -c ssl_key_file=/key -c wal_level=replica -c max_wal_senders=4'
  C=$CONTAINER
  # Not the server that only initializes the directory, which has no TCP.
  until_ok 60 docker exec "$C" psql -h 127.0.0.1 -U postgres -c 'select 1'
  P=$(port 5432)
  U="postgres://postgres:p%40ss%2Fw%3Ard@localhost:$P"
  sql() { docker exec -i "$C" psql -U postgres -X -A -t -q -v ON_ERROR_STOP=1 "$@"; }

  sql -c 'CREATE DATABASE shop' -c 'CREATE ROLE seller' -c 'CREATE DATABASE "odd na/me"'
  sql -d shop <<'SQL'
CREATE SCHEMA app;
CREATE TYPE app.mood AS ENUM ('good', 'bad');
CREATE TABLE app.items(id bigserial PRIMARY KEY, name text, mood app.mood, data bytea, at timestamptz DEFAULT now());
INSERT INTO app.items(name, mood, data) SELECT md5(i::text) || repeat('x', i % 50) || E'\n''"\\', 'good', decode(md5(i::text), 'hex') FROM generate_series(1, 60000) i;
CREATE INDEX ON app.items(name);
CREATE VIEW app.v AS SELECT count(*) FROM app.items;
CREATE FUNCTION app.f() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.name := 'x;'; RETURN NEW; END $$;
CREATE TRIGGER t BEFORE UPDATE ON app.items FOR EACH ROW EXECUTE PROCEDURE app.f();
GRANT SELECT ON app.items TO seller;
CREATE TABLE plain(x int);
INSERT INTO plain VALUES (1), (NULL);
SQL
  sum() {
    sql -d "$1" -c "SELECT md5(string_agg(t::text, ',' ORDER BY id)) FROM app.items t" -c 'SELECT count(*), sum(x) FROM plain' \
      -c 'SELECT * FROM app.v' -c "SELECT count(*) FROM pg_trigger WHERE tgname='t'"
  }
  before=$(sum shop)

  works "check" "$DRAIN" check "$U/shop"
  for format in custom directory tar sql; do
    works "backup $format" "$DRAIN" backup "$U/shop" "$WORK/$format" --format $format
    works "restore $format" "$DRAIN" restore "$WORK/$format" "$U/r_$format"
    same "$format has the same contents" "$before" "$(sum r_$format)"
    fails "restore over data" conflict "$DRAIN" restore "$WORK/$format" "$U/r_$format"
    sql -d r_$format -c 'DELETE FROM app.items' -c 'CREATE TABLE left_over(x int)'
    works "replace $format" "$DRAIN" restore "$WORK/$format" "$U/r_$format" --replace
    same "$format is replaced" "$before" "$(sum r_$format)"
  done
  works "restore with several jobs" "$DRAIN" restore "$WORK/custom" "$U/jobs" --jobs 4
  same "several jobs" "$before" "$(sum jobs)"

  # Without drain.
  if command -v zstd >/dev/null; then
    zstd -dcq "$WORK"/custom/*.dump.zst | docker exec -i "$C" pg_restore -U postgres -l >"$WORK/out" 2>&1 &&
      grep -q items "$WORK/out" && ok "pg_restore reads it" || bad "pg_restore reads it"
  fi

  for format in custom sql; do
    place=$WORK/inc-$format
    works "incremental $format" "$DRAIN" backup "$U/shop" "$place" --incremental --format $format
    first=$(stored "$place")
    works "incremental $format, nothing new" "$DRAIN" backup "$U/shop" "$place" --incremental --format $format
    again=$(stored "$place")
    [ $((again * 20)) -lt "$first" ] && ok "$first bytes, then $again" || bad "$first bytes, then $again"
    sql -d shop -c "INSERT INTO app.items(name) SELECT 'new' || repeat(md5(i::text), 20) FROM generate_series(1, 600) i"
    works "incremental $format, 1 % new" "$DRAIN" backup "$U/shop" "$place" --incremental --format $format
    third=$(stored "$place")
    [ $((third * 4)) -lt "$first" ] && ok "then $third" || bad "then $third"
    works "restore the last one" "$DRAIN" restore "$place" "$U/i_$format"
    same "incremental $format" "$(sum shop)" "$(sum i_$format)"
    sql -d shop -c "DELETE FROM app.items WHERE name LIKE 'new%'"
  done

  # The whole server.
  works "all databases" "$DRAIN" backup "$U" "$WORK/all" --globals
  count=$(sql -c "SELECT count(*) + 1 FROM pg_database WHERE datallowconn AND NOT datistemplate")
  same "they have files of their own" "$count" "$(ls "$WORK/all" | grep -c zst)"
  works "one of them" "$DRAIN" restore "$WORK/all" "$U/one" --database shop
  same "that one" "$before" "$(sum one)"
  works "one with an odd name" "$DRAIN" restore "$WORK/all" "$U/odd2" --database "odd na/me"
  fails "several into one" usage "$DRAIN" restore "$WORK/all" "$U/one" --replace

  sql -c "CREATE ROLE plain_user LOGIN PASSWORD 'p'" -c "CREATE DATABASE own OWNER plain_user" >/dev/null
  P=$(echo "$U" | sed 's#//[^@]*@#//plain_user:p@#')
  works "roles without the right to read passwords" "$DRAIN" backup "$P/own" "$WORK/own" --globals --compress none
  grep -q "CREATE ROLE plain_user" "$WORK"/own/*globals* && ! grep -q "PASSWORD '" "$WORK"/own/*globals* &&
    ok "roles, no passwords" || bad "roles, no passwords"

  works "only one table" "$DRAIN" dump "$U/shop" "$WORK/plain.sql" --table plain
  grep -q 'app.items' "$WORK/plain.sql" && bad "other tables too" || ok "only that"
  if [ "$1" != 9.6 ]; then
    works "basebackup" "$DRAIN" backup "$U" "$WORK/base" --format basebackup
    works "basebackup as a file" "$DRAIN" restore "$WORK/base" "$WORK/base.tar"
    tar tf "$WORK/base.tar" | grep -q '^global/pg_control$' && ok "is a data directory" || bad "is no data directory"
  fi

  fails "wrong password" authentication "$DRAIN" backup "postgres://postgres:no@localhost:$P/shop" "$WORK/none"
  fails "no such database" not_found "$DRAIN" backup "$U/nothing" "$WORK/none"
  fails "no such server" connection "$DRAIN" backup "postgres://postgres@localhost:1/x" "$WORK/none"
  [ ! -e "$WORK/none" ] || [ -z "$(find "$WORK/none" -type f)" ] && ok "failures leave no files" || bad "failures leave files"

  # Every way to protect the connection.
  for mode in disable allow prefer require; do
    works "sslmode=$mode" "$DRAIN" check "$U/shop?sslmode=$mode"
  done
  "$DRAIN" check "$U/shop?sslmode=require" --json | grep -q '"tls":"TLS' && ok "with TLS" || bad "without TLS"
  "$DRAIN" check "$U/shop?sslmode=disable" --json | grep -q '"tls":null' && ok "without TLS" || bad "with TLS"
  works "sslmode=verify-ca" "$DRAIN" check "$U/shop?sslmode=verify-ca&sslrootcert=$WORK/tls/ca.crt"
  works "sslmode=verify-full" "$DRAIN" backup "$U/shop?sslmode=verify-full&sslrootcert=$WORK/tls/ca.crt&schema=public" "$WORK/tlsb"
  fails "another certificate" connection "$DRAIN" check "$U/shop?sslmode=verify-full&sslrootcert=$WORK/tls/other.crt"
  byip=$(echo "$U" | sed 's/@localhost/@127.0.0.1/')
  fails "another name" connection "$DRAIN" check "$byip/shop?sslmode=verify-full&sslrootcert=$WORK/tls/ca.crt"
  works "another name, verify-ca" "$DRAIN" check "$byip/shop?sslmode=verify-ca&sslrootcert=$WORK/tls/ca.crt"

  # Its own programs, in its container.
  works "in the container" "$DRAIN" backup "postgres://postgres@localhost/shop" "$WORK/cont" --container "$C"

  # Killed in the middle.
  sql -d shop -c "CREATE TABLE big AS SELECT i, repeat(md5(i::text), 20) FROM generate_series(1, 600000) i"
  "$DRAIN" backup "$U/shop" "$WORK/cut" --incremental --compress zstd:19 >/dev/null 2>&1 &
  pid=$!
  until_ok 20 sh -c 'ps ax -o args | grep -v grep | grep -q "pg_dump.*/shop"'
  ps ax -o args | grep -v grep | grep pg_dump | grep -q 'p@ss\|p%40ss' && bad "the password is visible" || ok "no password in ps"
  # While it reads the big table, which takes longer than a second.
  until_ok 20 sh -c "docker exec $C psql -U postgres -Atc \"SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE query LIKE 'COPY public.big%'\" | grep -q t"
  if wait $pid; then bad "was too fast to be stopped"; else ok "a lost connection is an error"; fi
  [ -z "$(find "$WORK/cut" -type f 2>/dev/null)" ] && ok "and leaves no files" || bad "and leaves files"
  docker rm -f -v "$C" >/dev/null
}

for v in "$@"; do test_version "$v"; done
finish
