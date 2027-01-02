#!/bin/sh
# ci/live/schema.sh VERSION…: a database goes into a file, from there into another
# database, and both are the same. Needs the example `schema_sql` beside drain.
. "$(dirname "$0")/common.sh"
HERE=$(readlink -f "$(dirname "$0")")/schema
SQL=${SCHEMA_SQL:-$(dirname "$DRAIN")/examples/schema_sql}

fingerprint() { sed -n 's/.*"fingerprint":"\([0-9a-f]*\)".*/\1/p' "$1" | head -1; }

differs() { # WHAT COMMAND…: has to end with status 3
  what=$1 code=0
  shift
  "$@" >"$WORK/out" 2>&1 || code=$?
  if [ $code = 3 ]; then ok "$what"; else bad "$what: status $code"; sed 's/^/      /' "$WORK/out"; fi
}

test_version() {
  LABEL="schema postgres $1"
  start "schema$1" -p 127.0.0.1::5432 -e POSTGRES_PASSWORD=pass "postgres:$1-alpine"
  C=$CONTAINER
  until_ok 60 docker exec "$C" psql -h 127.0.0.1 -U postgres -c 'select 1'
  U="postgres://postgres:pass@localhost:$(port 5432)"
  sql() { docker exec -i "$C" psql -U postgres -X -A -t -q -v ON_ERROR_STOP=1 "$@"; }

  sql -c 'CREATE DATABASE one' -c 'CREATE DATABASE two' -c 'CREATE DATABASE empty'
  sql -d one <"$HERE/base.sql"
  sql -d one <"$HERE/short.sql"
  for since in 10 12 15 18; do
    [ "${1%%.*}" -lt $since ] || sql -d one <"$HERE/since-$since.sql"
  done

  works "init" "$DRAIN" init "$U/one" "$WORK/a.drn" --json
  first=$(fingerprint "$WORK/out")
  works "the file is the database" "$DRAIN" diff "$WORK/a.drn" "$U/one"
  works "a file from the file" "$DRAIN" init "$WORK/a.drn" "$WORK/b.drn"
  works "has the same bytes" cmp "$WORK/a.drn" "$WORK/b.drn"
  if grep -q -e btree_gist_ -e gbt_ "$WORK/a.drn"; then bad "no objects of extensions"; else ok "no objects of extensions"; fi

  "$SQL" "$WORK/a.drn" >"$WORK/a.sql" || bad "SQL from the file"
  works "another database from the file" sql -d two --single-transaction <"$WORK/a.sql"
  works "both databases are the same" "$DRAIN" diff "$U/one" "$U/two"

  works "init of a directory" "$DRAIN" init "$U/one" "$WORK/files"
  works "the files are the database" "$DRAIN" diff "$WORK/files" "$U/one"
  works "one file from many" "$DRAIN" init "$WORK/files" "$WORK/of-files.drn"
  works "is the same file" cmp "$WORK/a.drn" "$WORK/of-files.drn"
  for file in schema.drn users.drn app/items.drn app/touch.sql trade/orders.drn trade/stamp.sql; do
    if [ -s "$WORK/files/$file" ]; then ok "has $file"; else bad "has $file"; fi
  done
  while read -r line; do
    if sed 's/^ *//' "$WORK/files/trade/orders.drn" | grep -qxF -- "$line"; then ok "short: $line"
    else bad "short: $line"; missing=1; fi
  done <"$HERE/short.txt"
  [ -z "${missing:-}" ] || cat "$WORK/files/trade/orders.drn"
  works "init of the other one" "$DRAIN" init "$U/two" "$WORK/two.drn" --json
  same "the same fingerprint" "$first" "$(fingerprint "$WORK/out")"
  works "the same file" cmp "$WORK/a.drn" "$WORK/two.drn"

  # Everybody may read a schema, but before version 10 not what is in sequences.
  sql -d one -c "CREATE ROLE reader LOGIN PASSWORD 'pass'"
  works "init without rights" "$DRAIN" init "$(echo "$U" | sed 's/postgres:pass/reader:pass/')/one" "$WORK/reader.drn" --json
  if [ "${1%%.*}" -lt 10 ]; then
    if grep -q 'where sequence app.ticket starts' "$WORK/out"; then ok "says what it may not read"; else bad "says what it may not read"; fi
  else
    same "the same fingerprint without rights" "$first" "$(fingerprint "$WORK/out")"
  fi

  fails "init over a file" conflict "$DRAIN" init "$U/one" "$WORK/a.drn"
  works "unless it may" "$DRAIN" init "$U/one" "$WORK/a.drn" --replace
  fails "no such database" not_found "$DRAIN" init "$U/nothing" "$WORK/c.drn"
  printf 'users\n  id: int\n  id text\n' >"$WORK/bad.drn"
  fails "a file with a mistake" syntax "$DRAIN" diff "$WORK/bad.drn" "$U/one"
  if grep -q 'bad.drn: line 3, column 6' "$WORK/out"; then ok "says where"; else bad "says where"; cat "$WORK/out"; fi

  sql -d two -c 'ALTER TABLE users ADD extra int' -c 'DROP INDEX users_tags' -c "ALTER TYPE plan ADD VALUE 'big'"
  differs "diff after changes" "$DRAIN" diff "$WORK/a.drn" "$U/two"
  for line in '+  extra: int?' '-  index users_tags using gin: tags' '+enum plan: free | pro | team | big'; do
    if grep -qxF -- "$line" "$WORK/out"; then ok "has $line"; else bad "has $line"; sed 's/^/      /' "$WORK/out"; fi
  done
  differs "as JSON" "$DRAIN" diff "$WORK/a.drn" "$U/two" --json
  if grep -q '"name":"extra"' "$WORK/out"; then ok "JSON has the column"; else bad "JSON has the column"; cat "$WORK/out"; fi

  # Files that people have written in get the changes of the database, and nothing else.
  cp -r "$WORK/files" "$WORK/edited"
  sed -i 's/^  plan: .*/  # How they pay\n&  # see plan/' "$WORK/edited/users.drn"
  works "init over the files" "$DRAIN" init "$U/two" "$WORK/edited" --replace --json
  works "they are the other database" "$DRAIN" diff "$WORK/edited" "$U/two"
  lines=$(diff -r "$WORK/files" "$WORK/edited" | grep -c '^[<>]' || true)
  same "only these lines are others" "$lines" 8
  [ "$lines" = 8 ] || diff -r "$WORK/files" "$WORK/edited" || true
  works "and back" "$DRAIN" init "$U/one" "$WORK/edited" --replace
  works "they are the first database" "$DRAIN" diff "$WORK/edited" "$U/one"
  lines=$(diff -r "$WORK/files" "$WORK/edited" | grep -c '^[<>]' || true)
  same "only the comments are left" "$lines" 3
  cp "$WORK/a.drn" "$WORK/one-file.drn"
  works "init over one file" "$DRAIN" init "$U/two" "$WORK/one-file.drn" --replace
  works "it is the other database" "$DRAIN" diff "$WORK/one-file.drn" "$U/two"

  differs "a step from a database" "$DRAIN" schema derive-steps --from "$U/one" --schema "$WORK/one-file.drn" --steps "$WORK/steps" --check
  works "its file" "$DRAIN" schema derive-steps --from "$U/one" --schema "$WORK/one-file.drn" --steps "$WORK/steps" --name more
  works "is complete" "$DRAIN" schema derive-steps --from "$U/one" --schema "$WORK/one-file.drn" --steps "$WORK/steps" --check
  works "and stands there" test -s "$WORK/steps/0001-more.drn"

  works "init of an empty database" "$DRAIN" init "$U/empty" "$WORK/empty.drn"
  works "which is the file" "$DRAIN" diff "$U/empty" "$WORK/empty.drn"
  # It only reads.
  sql -c 'ALTER DATABASE one SET default_transaction_read_only = on'
  works "init of a read-only database" "$DRAIN" init "$U/one" "$WORK/a.drn" --replace
}

for v in ${*:-9.6 13 16 18 19}; do test_version "$v"; done
finish
