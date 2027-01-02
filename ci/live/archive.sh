#!/bin/sh
# ci/live/archive.sh VERSION…: archives of the format drain. What comes back has to be the
# same bit by bit, as PostgreSQL's own binary COPY shows it.
. "$(dirname "$0")/common.sh"
HERE=$(readlink -f "$(dirname "$0")")/archive

server() { # VERSION: starts one, and sets C and U
  start "archive$1" -p 127.0.0.1::5432 -e POSTGRES_PASSWORD=pass --shm-size 256m "postgres:$1-alpine" -c fsync=off
  C=$CONTAINER
  until_ok 60 docker exec "$C" psql -h 127.0.0.1 -U postgres -c 'select 1'
  U="postgres://postgres:pass@localhost:$(port 5432)"
}
sql() { docker exec -i "$C" psql -U postgres -X -A -t -q -v ON_ERROR_STOP=1 "$@"; }
rows() { docker exec -i "$C" psql -U postgres -X -q -d "$1" <"$HERE/rows.sql" 2>&1; }
fresh() { sql -c "DROP DATABASE IF EXISTS $1" -c "CREATE DATABASE $1" 2>/dev/null; }
tables() { sql -d "$1" -c "SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE nspname !~ '^(pg_|information)'"; }
fill() { # DATABASE VERSION
  sql -d "$1" <"$HERE/values.sql" >"$WORK/out" 2>&1 || bad "values"
  for since in 10 12 14 18; do
    [ "${2%%.*}" -lt $since ] || sql -d "$1" <"$HERE/since-$since.sql" >/dev/null
  done
}
same_rows() { # WHAT FILE DATABASE
  rows "$3" >"$WORK/there"
  if grep -q ERROR "$2" || [ "$(wc -l <"$2")" -lt 50 ]; then bad "$1: nothing to compare"; fi
  if cmp -s "$2" "$WORK/there"; then ok "$1"; else bad "$1"; diff "$2" "$WORK/there" | head -20; fi
}
field() { sed -n "s/.*\"$1\":\([0-9]*\).*/\1/p" "$WORK/out" | head -1; }
has() { if grep -q -- "$2" "$WORK/out"; then ok "$1"; else bad "$1"; sed 's/^/      /' "$WORK/out"; fi; }

whole() {
  works "backup" "$DRAIN" backup "$U/one" "$WORK/place" --format drain
  works "list" "$DRAIN" list "$WORK/place"
  works "verify" "$DRAIN" verify "$WORK/place"
  works "restore into a new database" "$DRAIN" restore "$WORK/place" "$U/two"
  same_rows "the same bit by bit" "$WORK/one" two
  works "the same schema" "$DRAIN" diff "$U/one" "$U/two"
  works "the schema in the archive" "$DRAIN" diff "$WORK/place/$(ls "$WORK/place" | grep drain)" "$U/two"
  fails "restore over data" conflict "$DRAIN" restore "$WORK/place" "$U/two"
  sql -d two -c 'DELETE FROM sales' -c 'CREATE TABLE left_over(x int)' -c 'SELECT lo_unlink(5001), lo_create(77)' >/dev/null
  works "replace" "$DRAIN" restore "$WORK/place" "$U/two" --replace
  same_rows "the same after that" "$WORK/one" two

  works "backup with several connections" "$DRAIN" backup "$U/one" "$WORK/jobs" --format drain --jobs 4 --compress-threads 4
  works "restore with several connections" "$DRAIN" restore "$WORK/jobs" "$U/jobs" --jobs 4 --compress-threads 4
  same_rows "the same with several connections" "$WORK/one" jobs
  works "the same schema with several connections" "$DRAIN" diff "$U/one" "$U/jobs"

  for how in none zstd:19; do
    works "dump into a file, $how" "$DRAIN" dump "$U/one" "$WORK/$how.drain" --compress $how
    fresh two
    works "restore the file, $how" "$DRAIN" restore "$WORK/$how.drain" "$U/two"
    same_rows "the same out of a file, $how" "$WORK/one" two
  done
  FILE=$WORK/zstd:19.drain

  works "backup with a password" "$DRAIN" backup "$U/one" "$WORK/sealed" --format drain --password secret
  fails "restore without it" authentication "$DRAIN" restore "$WORK/sealed" "$U/two" --replace
  works "verify with it" "$DRAIN" verify "$WORK/sealed" --password secret
  works "restore with it" "$DRAIN" restore "$WORK/sealed" "$U/two" --replace --password secret
  same_rows "the same after encryption" "$WORK/one" two
}

exported() {
  works "export" "$DRAIN" export "$FILE" --out "$WORK/a.sql"
  fails "export over a file" conflict "$DRAIN" export "$FILE" --out "$WORK/a.sql"
  fresh sql
  works "psql runs it" sql -d sql --single-transaction -f - <"$WORK/a.sql"
  same_rows "the same out of SQL" "$WORK/one" sql
  works "the same schema out of SQL" "$DRAIN" diff "$U/one" "$U/sql"
  "$DRAIN" export "$FILE" --schema-only >"$WORK/before.sql" || bad "export of the schema"
  "$DRAIN" export "$FILE" --data-only --table sales --column amount --column id >"$WORK/some.sql" || bad "export of columns"
  if grep -q '^COPY' "$WORK/before.sql"; then bad "schema without rows"; else ok "schema without rows"; fi
  same "columns without schema" "COPY public.sales (id, amount) FROM stdin" "$(grep '^COPY\|^CREATE' "$WORK/some.sql" | sed 's/COPY sales/COPY public.sales/; s/ WITH.*//')"
}

parts() {
  fresh part
  works "one table" "$DRAIN" restore "$FILE" "$U/part" --table sales --json
  used=$(field bytes)
  if [ "$used" -lt $(($(stat -c %s "$FILE") / 5)) ]; then ok "reads $used bytes of $(stat -c %s "$FILE")"; else bad "reads $used bytes"; fi
  q="SELECT md5(string_agg(s::text, ',' ORDER BY id)) FROM sales s"
  same "its rows" "$(sql -d one -c "$q")" "$(sql -d part -c "$q")"
  same "only that, its key, index and sequence" 4 "$(tables part)"
  same "the sequence goes on" "$(sql -d one -c "SELECT nextval('sales_id_seq')")" "$(sql -d part -c "SELECT nextval('sales_id_seq')")"
  fails "it is there already" conflict "$DRAIN" restore "$FILE" "$U/part" --table sales
  works "another beside it" "$DRAIN" restore "$FILE" "$U/part" --table made --table bools --table 'odd*.Table*'
  works "replace one" "$DRAIN" restore "$FILE" "$U/part" --table made --table bools --replace
  fails "values are rows of another table" usage "$DRAIN" restore "$FILE" "$U/part" --table made --replace
  q="SELECT md5(string_agg(s::text, ',' ORDER BY id)) FROM made s"
  same "a table with types" "$(sql -d one -c "$q")" "$(sql -d part -c "$q")"
  fails "no such table" not_found "$DRAIN" restore "$FILE" "$U/part" --table nobody
  fails "no such column" not_found "$DRAIN" restore "$FILE" "$U/part" --table sales --column nobody
  fails "columns of what" usage "$DRAIN" restore "$FILE" "$U/part" --column id

  fresh part
  works "some columns" "$DRAIN" restore "$FILE" "$U/part" --table texts --column id --column b --json
  columns=$(field bytes)
  if [ "$columns" -lt 200000 ]; then ok "reads $columns bytes"; else bad "reads $columns bytes"; fi
  q="SELECT md5(string_agg(id || coalesce(b, '-'), ',' ORDER BY id)) FROM texts"
  same "their values" "$(sql -d one -c "$q")" "$(sql -d part -c "$q")"
  same "only these" "b,id" "$(sql -d part -c "SELECT string_agg(attname, ',' ORDER BY attname) FROM pg_attribute WHERE attrelid='texts'::regclass AND attnum>0")"
  works "two that need each other" "$DRAIN" restore "$FILE" "$U/part" --table hens --table eggs
  same "with their keys" 2 "$(sql -d part -c "SELECT count(*) FROM pg_constraint WHERE contype='f'")"
  works "one of them" "$DRAIN" restore "$FILE" "$U/part" --table chain --table children
  same "with columns of the parent" 3 "$(sql -d part -c "SELECT count(*) FROM pg_attribute WHERE attrelid='children'::regclass AND attnum>0")"

  fresh part
  works "only the schema" "$DRAIN" restore "$FILE" "$U/part" --schema-only
  works "the schema is the same" "$DRAIN" diff "$U/one" "$U/part"
  same "no rows" 0 "$(sql -d part -c 'SELECT (SELECT count(*) FROM sales) + (SELECT count(*) FROM texts)')"
  works "only the rows" "$DRAIN" restore "$FILE" "$U/part" --data-only
  works "the schema is still the same" "$DRAIN" diff "$U/one" "$U/part"
  # Views that are made without rows have none afterwards, as nobody has filled them.
  same_rows "rows into a schema that is there" "$WORK/one" part
  sql -d part -c "UPDATE sales SET region = 'x'"
  works "only the rows again" "$DRAIN" restore "$FILE" "$U/part" --data-only --table sales --replace
  q="SELECT md5(string_agg(s::text, ',' ORDER BY id)) FROM sales s"
  same "instead of what was there" "$(sql -d one -c "$q")" "$(sql -d part -c "$q")"

  if [ "$1" -ge 12 ]; then
    fresh part
    works "a table with its partitions" "$DRAIN" restore "$FILE" "$U/part" --table logs
    q="SELECT md5(string_agg(l::text, ',' ORDER BY id)) FROM logs l"
    same "rows of all partitions" "$(sql -d one -c "$q")" "$(sql -d part -c "$q")"
    works "a partition alone" "$DRAIN" restore "$FILE" "$U/part" --table logs_old --table hashed_1 --replace
    fresh part
    works "one partition without the others" "$DRAIN" restore "$FILE" "$U/part" --table hashed_1
    same "its own rows" "$(sql -d one -c 'SELECT count(*), sum(n) FROM hashed_1')" "$(sql -d part -c 'SELECT count(*), sum(n) FROM hashed_1')"
  fi
}

damaged() {
  # A byte in the middle of the rows: what was restored by then must not stay.
  cp "$FILE" "$WORK/bad.drain"
  size=$(stat -c %s "$FILE")
  printf '\377' | dd of="$WORK/bad.drain" bs=1 seek=$((size * 2 / 3)) conv=notrunc 2>/dev/null
  cmp -s "$FILE" "$WORK/bad.drain" && printf '\376' | dd of="$WORK/bad.drain" bs=1 seek=$((size * 2 / 3)) conv=notrunc 2>/dev/null
  fresh broken
  fails "a damaged archive" corrupt "$DRAIN" restore "$WORK/bad.drain" "$U/broken"
  same "leaves nothing" 0 "$(tables broken)"
  sql -d broken -c 'CREATE TABLE mine(x int)' -c 'INSERT INTO mine VALUES (1)'
  fails "a damaged archive over data" corrupt "$DRAIN" restore "$WORK/bad.drain" "$U/broken" --replace
  same "leaves what was there" 1 "$(sql -d broken -c 'SELECT x FROM mine')"
  fails "export of a damaged archive" corrupt "$DRAIN" export "$WORK/bad.drain" --out "$WORK/bad.sql"
  if [ -e "$WORK/bad.sql" ]; then bad "leaves no file"; else ok "leaves no file"; fi
  works "whatever is damaged" python3 "$HERE/damage.py" "$DRAIN" "$FILE" 300
  head -c $((size - 100)) "$FILE" >"$WORK/cut.drain"
  fails "an archive without its end" corrupt "$DRAIN" restore "$WORK/cut.drain" "$U/broken" --replace
  # A view that cannot be filled any more fails when all rows are there.
  sql -d late -c 'CREATE TABLE n AS SELECT 1 AS n' -c 'CREATE MATERIALIZED VIEW v AS SELECT 1/n AS n FROM n' -c 'UPDATE n SET n = 0'
  works "backup of a view that fails" "$DRAIN" dump "$U/late" "$WORK/late.drain"
  fails "restore that fails at the end" tool_failed "$DRAIN" restore "$WORK/late.drain" "$U/broken" --replace
  same "leaves what was there then too" 1 "$(sql -d broken -c 'SELECT x FROM mine')"
}

refused() {
  fails "incremental" usage "$DRAIN" backup "$U/one" "$WORK/no" --format drain --incremental
  fails "too much compression" usage "$DRAIN" backup "$U/one" "$WORK/no" --format drain --compress zstd:20
  fails "gzip" usage "$DRAIN" backup "$U/one" "$WORK/no" --format drain --compress gzip
  fails "rows without a schema" usage "$DRAIN" backup "$U/one" "$WORK/no" --format drain --data-only
  fails "some columns" usage "$DRAIN" backup "$U/one" "$WORK/no" --format drain --table sales --column id
  fails "arguments for pg_dump" usage "$DRAIN" backup "$U/one" "$WORK/no" --format drain --tool-arg=-x
  fails "another database" incompatible "$DRAIN" restore "$FILE" "$WORK/app.db"
  works "a dump of pg_dump" "$DRAIN" backup "$U/one" "$WORK/custom" --table sales
  fails "columns out of that" usage "$DRAIN" restore "$WORK/custom" "$U/part" --replace --table sales --column id
  fails "export of that" usage "$DRAIN" export "$WORK/custom" --out "$WORK/no.sql"
}

told() { # What the archive does not hold is said when it is made.
  sql -d rights <<'SQL'
CREATE ROLE owner_x;
CREATE ROLE reader_x;
CREATE TABLE a(x int);
ALTER TABLE a OWNER TO owner_x;
CREATE TABLE b(x int);
GRANT SELECT ON b TO reader_x;
ALTER DATABASE rights SET work_mem = '5MB';
ALTER DEFAULT PRIVILEGES GRANT SELECT ON TABLES TO reader_x;
COMMENT ON DATABASE rights IS 'x';
SQL
  works "backup of rights" "$DRAIN" backup "$U/rights" "$WORK/rights" --format drain
  has "says owners" 'owner owner_x of public.a'
  has "says rights" 'right'
  has "says settings" 'work_mem'
  works "some tables" "$DRAIN" backup "$U/one" "$WORK/some" --format drain --table sales --exclude-table hens
  works "restore these" "$DRAIN" restore "$WORK/some" "$U/some"
  same "only these" 4 "$(tables some)"
}

reader() { # read.py knows only docs/format.md. What it reads has to be what the server has.
  python() { docker run --rm -v "$HERE:/t:ro" -v "$WORK:/w" -e PYTHONDONTWRITEBYTECODE=1 python:3-alpine python3 "$@"; }
  for file in none zstd:19; do
    works "another reader reads all, $file" python /t/read.py "/w/$file.drain" --check
    works "and each table, $file" python /t/tables.py "/w/$file.drain" /w/read.sums /w/read.sql
    sql -d one -f - <"$WORK/read.sql" 2>&1 | sed 's/ .*//' >"$WORK/server.sums"
    if [ "$(wc -l <"$WORK/server.sums")" -lt 30 ]; then bad "the server has too few tables"; fi
    same "as the server has them, $file" "others: " "others: $(paste -d' ' "$WORK/server.sums" "$WORK/read.sums" | awk '$1 != $NF')"
  done
}

elsewhere() { # Another encoding, and the programs in the container of the server
  for db in latin latin2; do sql -c "CREATE DATABASE $db ENCODING 'LATIN1' LC_COLLATE 'C' LC_CTYPE 'C' TEMPLATE template0"; done
  sql -c "CREATE DATABASE utf ENCODING 'UTF8' TEMPLATE template0"
  sql -d latin <<'SQL'
SET client_encoding = 'UTF8';
CREATE TYPE "größe" AS ENUM ('klein', 'groß');
CREATE TABLE "straße" (id int PRIMARY KEY, "für" text DEFAULT 'é', g "größe", gs "größe"[]);
INSERT INTO "straße" VALUES (1, 'Köln \ £', 'groß', '{groß,klein}'), (2, NULL, NULL, NULL), (3, DEFAULT, 'klein', '{}');
SQL
  streets() { echo "SET client_encoding = 'UTF8'; SELECT * FROM \"straße\" ORDER BY id" | sql -d "$1" -f -; }
  works "backup of LATIN1" "$DRAIN" dump "$U/latin" "$WORK/latin.drain"
  for db in latin2 utf; do
    works "restore into $db" "$DRAIN" restore "$WORK/latin.drain" "$U/$db"
    same "the same in $db" "$(streets latin)" "$(streets "$db")"
  done
  works "a column with a name like that" "$DRAIN" restore "$WORK/latin.drain" "$U/utf" --table 'straße' --column id --column g --replace
  works "export of LATIN1" "$DRAIN" export "$WORK/latin.drain" --out "$WORK/latin.sql" --json
  same "counts rows" 3 "$(field rows)"
  fresh utf
  works "psql runs that too" sql -d utf -f - <"$WORK/latin.sql"
  same "the same out of SQL" "$(streets latin)" "$(streets utf)"

  inside=postgres://postgres:pass@localhost
  works "backup in a container" "$DRAIN" dump "$inside/one" "$WORK/inside.drain" --container "$C"
  fresh two
  works "restore in a container" "$DRAIN" restore "$WORK/inside.drain" "$inside/two" --container "$C"
  # Since the first look at it, a sequence has gone on.
  rows one >"$WORK/now"
  same_rows "the same through a container" "$WORK/now" two
}

moment() { # Somebody moves money all the time. Every moment has the same sum.
  sql -d moving <<'SQL'
CREATE TABLE a AS SELECT i AS id, 100 AS n, repeat('x', 200) AS fill FROM generate_series(1, 30000) i;
CREATE TABLE b AS SELECT * FROM a;
CREATE TABLE c AS SELECT * FROM a;
CREATE TABLE d AS SELECT * FROM a;
ALTER TABLE a ADD PRIMARY KEY (id);
ALTER TABLE b ADD PRIMARY KEY (id);
ALTER TABLE c ADD PRIMARY KEY (id);
ALTER TABLE d ADD PRIMARY KEY (id);
SQL
  cat >"$WORK/move.sql" <<'SQL'
\set one random(1, 30000)
\set two random(1, 30000)
BEGIN;
UPDATE a SET n = n - 5 WHERE id = :one;
UPDATE b SET n = n + 2 WHERE id = :two;
UPDATE c SET n = n + 2 WHERE id = :two;
UPDATE d SET n = n + 1 WHERE id = :one;
COMMIT;
SQL
  docker cp -q "$WORK/move.sql" "$C:/tmp/move.sql"
  docker exec "$C" pgbench -U postgres -n -c 4 -T 12 -f /tmp/move.sql moving >"$WORK/bench" 2>&1 &
  bench=$!
  for i in 1 2 3; do
    works "backup while rows change, $i" "$DRAIN" backup "$U/moving" "$WORK/moving" --format drain --jobs 4
    works "restore it, $i" "$DRAIN" restore "$WORK/moving" "$U/still" --replace
    same "one moment of it, $i" 12000000 "$(sql -d still -c 'SELECT (SELECT sum(n) FROM a) + (SELECT sum(n) FROM b) + (SELECT sum(n) FROM c) + (SELECT sum(n) FROM d)')"
  done
  if kill -0 $bench 2>/dev/null; then ok "rows did change"; else bad "nothing changed at the end"; fi
  wait $bench || bad "the changes"
}

test_version() {
  LABEL="archive postgres $1"
  server "$1"
  for db in one rights moving late; do sql -c "CREATE DATABASE $db"; done
  fill one "$1"
  rows one >"$WORK/one"
  whole
  exported
  reader
  parts "${1%%.*}"
  damaged
  refused
  told
  elsewhere
  moment
}

upgrade() { # FROM TO: an archive of an older server in a newer one
  LABEL="archive postgres $1 to $2"
  server "$1"
  sql -c 'CREATE DATABASE one'
  fill one "$1"
  sql -d one -c 'ALTER TABLE every_type DROP COLUMN IF EXISTS gone' >/dev/null 2>&1
  for c in $(sql -d one -c "SELECT attname FROM pg_attribute WHERE attrelid='every_type'::regclass AND attnum>0 AND (atttypid::regtype::text ~ '^(abstime|reltime|tinterval|unknown|smgr|pg_node_tree|aclitem|opaque)')"); do
    sql -d one -c "ALTER TABLE every_type DROP COLUMN $c"
  done
  works "backup" "$DRAIN" dump "$U/one" "$WORK/old.drain"
  rows one >"$WORK/old"
  "$DRAIN" init "$U/one" "$WORK/old.drn" --replace >/dev/null 2>&1
  server "$2"
  works "restore" "$DRAIN" restore "$WORK/old.drain" "$U/new"
  if [ "$1" = 9.6 ]; then
    # It shows numbers in other words, and has other hashes, which change the order in a
    # view. So the first of the two sums counts, and only for
    # the table with types of its own the text.
    rows new >"$WORK/new"
    for f in old new; do awk '/  -$/ { if (name == "public.made") name = "made"; else if (name) { print name, $1; name = "" } next } { name = $0 == "public.by_region" ? "" : $0 } !/^public|^app|^"odd/' "$WORK/$f" >"$WORK/$f.sums"; done
    same "the same bit by bit" "$(cat "$WORK/old.sums")" "$(cat "$WORK/new.sums")"
    diff "$WORK/old.sums" "$WORK/new.sums" || true
  else
    same_rows "the same bit by bit" "$WORK/old" new
  fi
  works "the same schema" "$DRAIN" diff "$WORK/old.drn" "$U/new"
}

for v in ${*:-9.6 13 16 18 19 9.6-19 13-18}; do
  case $v in
    *-*) upgrade "${v%-*}" "${v#*-}" ;;
    *) test_version "$v" ;;
  esac
done
finish
