#!/bin/sh
# ci/live/migrate.sh VERSION…: a database goes through the steps and back again, while
# programs of both versions use it. Nobody may have to wait for long.
. "$(dirname "$0")/common.sh"
HERE=$(readlink -f "$(dirname "$0")")/migrate
BOOKS=${BOOKS:-200000}
# Milliseconds that a transaction may take, with `--max-wait 2s`.
LONGEST=2500

project() { # DIRECTORY: a repository with the schema and its steps, one commit for each
  mkdir -p "$1"
  cd "$1"
  git init -q .
  for file in "$HERE"/0*.sql; do
    n=$(basename "$file" .sql)
    sql -d model <"$file"
    works "$n: init" "$DRAIN" init "$U/model" schema.drn --replace
    if [ "$n" != 0000 ]; then
      works "$n: derive-steps" "$DRAIN" schema derive-steps --name "${n#*-}"
      if [ -s "$HERE/$n.step" ]; then
        { head -3 "steps/$n.drn"; echo; cat "$HERE/$n.step"; } >step
        mv step "steps/$n.drn"
        works "$n: with answers" "$DRAIN" schema derive-steps
      fi
      works "$n: has no questions" "$DRAIN" schema derive-steps --check
    fi
    git add -A
    git -c user.name=test -c user.email=test@example.com commit -qm "$n"
  done
}

drains() { # WHAT COMMAND PLACE-AND-OPTIONS…: it works, and the schema is what it should be then
  what=$1 command=$2
  shift 2
  works "$what" "$DRAIN" "$command" "$U/$DB" "$WORK/place-$DB" --max-wait 2s -v "$@"
  if grep -q "not quite" "$WORK/out"; then bad "$what leaves something"; sed 's/^/      /' "$WORK/out"; fi
}

program() { # N: a program that knows the form N uses the database until stopped
  docker exec "$C" sh -c "rm -rf /load$1 && mkdir /load$1"
  docker exec -d "$C" sh -c "cd /load$1 && while [ ! -e stop ]; do
    pgbench -U postgres -n -l -c 4 -j 2 -T 2 -D books=$BOOKS -f /migrate/form$1.pgb live >>out 2>&1; done; touch stopped"
}

stop() { # N
  docker exec "$C" sh -c "touch /load$1/stop; until [ -e /load$1/stopped ]; do sleep 0.1; done"
  if docker exec "$C" grep -i -e error -e abort "/load$1/out" >"$WORK/errors"; then
    bad "the program with form $1 had errors"
    sort "$WORK/errors" | uniq -c | head -5
  else ok "the program with form $1 had no errors"; fi
  longest=$(docker exec "$C" sh -c "cat /load$1/pgbench_log.* | awk '\$3 > m { m = \$3 } END { print int(m / 1000), NR }'")
  made=$((made + ${longest#* }))
  if [ "${longest% *}" -lt $LONGEST ]; then ok "form $1: ${longest#* } transactions, none took longer than ${longest% *} ms"
  else bad "form $1: one transaction took ${longest% *} ms"; fi
}

database() { # NAME ROWS: one in the first form
  DB=$1
  sql -c "CREATE DATABASE $DB"
  sql -d "$DB" <"$HERE/0000.sql"
  sql -d "$DB" -v books="$2" <"$HERE/rows.sql"
}

books() { # the rows in their first form, whatever the order of the columns is
  sql -d "$DB" -c "SELECT count(*), md5(string_agg(md5(concat_ws('|', id, name, price, coalesce(state, '-'), coalesce(junk, '-'), code)), '' ORDER BY id)) FROM books" \
    -c "SELECT count(*), md5(string_agg(md5(concat_ws('|', id, name, plan)), '' ORDER BY id)) FROM users" \
    -c "SELECT count(*), md5(string_agg(md5(concat_ws('|', at, book, note)), '' ORDER BY book)) FROM visits"
}

under_load() {
  database live "$BOOKS"
  made=0
  program 0
  for n in 1 2 3 4; do
    drains "step $n under load" migrate
    program $n
    sleep 2
    stop $((n - 1))
    drains "finish $n" finish
  done
  drains "step 5" migrate
  same "only rows that are not new" "$(sql -d live -c 'SELECT count(*) FROM books WHERE pages = 0')" 0
  drains "nothing to do" migrate
  works "it is the schema" "$DRAIN" diff "$U/live" schema.drn
  drains "step 5 back" rollback
  for n in 3 2 1 0; do
    drains "back to $n under load" rollback
    program $n
    sleep 2
    stop $((n + 1))
    drains "finish the way back to $n" finish
  done
  stop 0
  works "it is the first schema" "$DRAIN" diff "$U/live" "$WORK/first.drn"
  # Each transaction has made one row.
  same "no row was lost" "$(sql -d live -c 'SELECT count(*) FROM books')" $((BOOKS + made))
}

there_and_back() {
  database calm 5000
  first=$(books)
  drains "all steps" migrate --finish
  works "it is the last schema" "$DRAIN" diff "$U/calm" schema.drn
  for n in 4 3 2 1 0; do drains "back to $n" rollback --finish; done
  works "it is the schema it was" "$DRAIN" diff "$U/calm" "$WORK/first.drn"
  same "with the same rows" "$(books)" "$first"
  drains "a step that is undone before it is finished" migrate
  drains "undone" rollback
  works "nothing is left of it" "$DRAIN" diff "$U/calm" "$WORK/first.drn"
  same "and the rows are the same" "$(books)" "$first"
  fails "nothing to finish" conflict "$DRAIN" finish "$U/calm" "$WORK/place-calm"
  fails "nothing to undo" conflict "$DRAIN" rollback "$U/calm" "$WORK/place-calm"
}

held() { # somebody has a long transaction
  database held 5000
  docker exec -d "$C" psql -U postgres -d held -c 'BEGIN' -c 'SELECT count(*) FROM books' -c 'SELECT pg_sleep(8)' -c 'COMMIT'
  sleep 1
  fails "a lock that is not given" busy "$DRAIN" migrate "$U/held" "$WORK/place-held" --max-wait 1s --give-up 3s
  begin=$(date +%s%N)
  sql -d held -c "UPDATE books SET price = '1' WHERE id = 1"
  took=$((($(date +%s%N) - begin) / 1000000))
  if [ $took -lt 1000 ]; then ok "others go on meanwhile"; else bad "others had to wait for $took ms"; fi
  drains "the same command waits for its moment" migrate --finish
  works "and comes to the end" "$DRAIN" diff "$U/held" schema.drn
}

interrupted() {
  database cut 300000
  first=$(books)
  for after in 1.5 2 2.5 3 4; do
    "$DRAIN" migrate "$U/cut" "$WORK/place-cut" >/dev/null 2>&1 &
    pid=$!
    sleep $after
    kill -9 $pid 2>/dev/null || true
    wait $pid 2>/dev/null || true
    # The server has to notice it.
    until_ok 20 sh -c "[ \"\$(docker exec $C psql -U postgres -X -A -t -c \"SELECT count(*) FROM pg_locks WHERE locktype = 'advisory'\")\" = 0 ]"
  done
  drains "goes on after it was killed" migrate --finish
  works "up to the end" "$DRAIN" diff "$U/cut" schema.drn
  same "with all rows" "$(sql -d cut -c 'SELECT count(*), count(DISTINCT owner), sum(price) FROM books')" "300000|10|$(sql -c 'SELECT sum((i % 500 + 0.5)::numeric(12,2)) FROM generate_series(1, 300000) i')"
}

by_hand() {
  database hand 100
  sql -d hand -c 'ALTER TABLE books ADD extra int'
  fails "a schema that nobody knows" conflict "$DRAIN" migrate "$U/hand" "$WORK/place-hand"
  if grep -q extra "$WORK/out"; then ok "it says what is different"; else bad "it says what is different"; cat "$WORK/out"; fi
  sql -d hand -c 'ALTER TABLE books DROP extra'
  drains "without it" migrate
  sql -d hand -c 'ALTER TABLE users ADD extra int'
  fails "a change while both forms are there" conflict "$DRAIN" finish "$U/hand" "$WORK/place-hand"
  sql -d hand -c 'ALTER TABLE users DROP extra'
  drains "and without that" finish
  # Rows that the next step does not allow. Which of two should go is not for drain to say.
  sql -d hand -c 'UPDATE books SET price = -1 WHERE id = 9'
  before=$(second)
  own=$(sql -d hand -c 'SELECT code FROM books WHERE id = 5')
  sql -d hand -c "UPDATE books SET code = (SELECT code FROM books WHERE id = 6) WHERE id = 5"
  fails "a value that is there twice" conflict "$DRAIN" migrate "$U/hand" "$WORK/place-hand" --finish --set-aside
  sql -d hand -c "UPDATE books SET code = '$own' WHERE id = 5"
  fails "a row that does not fit" conflict "$DRAIN" migrate "$U/hand" "$WORK/place-hand" --finish
  drains "is set aside if that is wanted" migrate --finish --set-aside
  same "and is not there then" "$(sql -d hand -c 'SELECT count(*) FROM books')" 99
  for n in 4 3 2 1; do drains "back to $n" rollback --finish; done
  same "it has come back" "$(second)" "$before"
}

second() { # books in their second form
  sql -d hand -c "SELECT count(*), md5(string_agg(t::text, ',' ORDER BY id)) FROM (SELECT id, title, price, state, junk, code, owner FROM books) t"
}

rehearsed() {
  database shop 2000
  works "a backup" "$DRAIN" backup "$U/shop" "$WORK/nightly" --format drain
  sql -c 'CREATE DATABASE test'
  works "a rehearsal" "$DRAIN" rehearse "$WORK/nightly" "$U/test" --json
  if grep -q '"same":true' "$WORK/out"; then ok "it comes back as it was"; else bad "it comes back as it was"; cat "$WORK/out"; fi
  fails "into a database with something in it" conflict "$DRAIN" rehearse "$WORK/nightly" "$U/test"
  works "unless it may" "$DRAIN" rehearse "$WORK/nightly" "$U/test" --replace
  works "only the schema" "$DRAIN" rehearse "$WORK/nightly" "$U/test" --replace --schema-only
}

twice() { # there, back, and there again, with what is hard about it
  old=$PWD
  mkdir "$WORK/twice-$1"
  cd "$WORK/twice-$1"
  git init -q .
  for form in old new; do
    sql -c "CREATE DATABASE form_$form"
    [ $form = old ] || sql -d form_new <"$HERE/twice/old.sql"
    sql -d form_$form <"$HERE/twice/$form.sql"
    works "twice: $form" "$DRAIN" init "$U/form_$form" schema.drn --replace
    if [ $form = new ]; then
      "$DRAIN" schema derive-steps --name hard >/dev/null 2>&1 || true
      for file in steps/*; do { head -3 "$file"; echo; cat "$HERE/twice/step"; } >step; mv step "$file"; done
      works "twice: has no questions" "$DRAIN" schema derive-steps --check
    fi
    git add -A
    git -c user.name=test -c user.email=test@example.com commit -qm $form
  done
  DB=twice
  sql -c "CREATE DATABASE twice"
  sql -d twice <"$HERE/twice/old.sql"
  sql -d twice <"$HERE/twice/rows.sql"
  first=$(hard)
  receipts=
  for way in finished open finished; do
    drains "twice: there, $way" migrate $([ $way = open ] || echo --finish)
    same "one open ticket for a seat" "$(sql -d twice -c "SELECT count(*) - count(DISTINCT seat) FROM tickets WHERE state = 'open'")" 0
    same "each sale has its receipt" "$(sql -d twice -c "SELECT count(*) FROM sales s JOIN receipts r ON r.id = s.receipt AND r.name = s.name")" 500
    # Rows that the step has made are the same ones each time, as others refer to them.
    if [ -z "$receipts" ]; then
      sql -d twice -c "INSERT INTO stamps (receipt) SELECT id FROM receipts WHERE name IN ('sale 7', 'sale 8')"
      receipts=$(made)
    else same "the receipts are those of the first time" "$(made)" "$receipts"; fi
    drains "twice: and back" rollback $([ $way = open ] || echo --finish)
    same "all is as it was" "$(hard)" "$first"
  done
  cd "$old"
}

made() {
  sql -d twice -c "SELECT count(*), md5(string_agg(r::text, ',' ORDER BY id)) FROM receipts r" \
    -c "SELECT count(*), sum(s.receipt) FROM stamps s JOIN receipts r ON r.id = s.receipt"
}

hard() {
  for t in drafts tickets receipts sales notes; do
    sql -d twice -c "SELECT '$t', count(*), md5(string_agg(t::text, ',' ORDER BY id)) FROM $t t"
  done
}

people() { sql -d "$DB" -c "SELECT string_agg(concat_ws('|', name, $1), ' ' ORDER BY id) FROM users"; }

example() { # the one of docs/first-migration.md, with `down` and without
  old=$PWD
  for DB in with_down without_down; do
    mkdir "$WORK/$DB-$1"
    cd "$WORK/$DB-$1"
    git init -q .
    sql -c "CREATE DATABASE $DB"
    sql -d $DB <<S
CREATE TABLE users (id bigserial PRIMARY KEY, name text NOT NULL, email text NOT NULL, phone text);
INSERT INTO users (name, email, phone) VALUES ('Ann', 'ann@old', '01'), ('Bob', 'bob@old', NULL), ('Cleo', 'cleo@old', '03');
S
    works "$DB: init" "$DRAIN" init "$U/$DB" schema.drn
    git add -A
    git -c user.name=test -c user.email=test@example.com commit -qm old
    sed '/^  phone/d; s/^  email: .*/  user_emails: [str]/' schema.drn >new && mv new schema.drn
    "$DRAIN" schema derive-steps --name emails >/dev/null 2>&1 || true
    {
      head -3 steps/0001-emails.drn
      printf '\ntable users\n  user_emails: up ARRAY[email]\n'
      [ $DB = without_down ] || echo '  email: down user_emails[1]'
      printf '  email: drop\n  phone: drop\n'
    } >step
    mv step steps/0001-emails.drn
    works "$DB: has no questions" "$DRAIN" schema derive-steps --check
    drains "$DB: there" migrate
    sql -d $DB -c "UPDATE users SET email = 'ann@new' WHERE name = 'Ann'"
    same "$DB: the new form follows the old one" "$(people 'user_emails::text')" 'Ann|{ann@new} Bob|{bob@old} Cleo|{cleo@old}'
    drains "$DB: finish" finish
    sql -d $DB -c "UPDATE users SET user_emails = '{cleo@new}' WHERE name = 'Cleo'" -c "INSERT INTO users (name, user_emails) VALUES ('Finn', '{finn@new}')"
    if [ $DB = with_down ]; then
      drains "$DB: back" rollback --finish
      same "$DB: what is new has stayed" "$(people 'email, phone')" 'Ann|ann@new|01 Bob|bob@old Cleo|cleo@new|03 Finn|finn@new'
    else
      fails "$DB: a new row without an old value" conflict "$DRAIN" rollback "$U/$DB" "$WORK/place-$DB" --finish
      drains "$DB: back without it" rollback --finish --set-aside
      same "$DB: old rows are what they were" "$(people 'email, phone')" 'Ann|ann@new|01 Bob|bob@old Cleo|cleo@old|03'
      drains "$DB: there again" migrate --finish
      same "$DB: and everything is as it was there" "$(people 'user_emails::text')" 'Ann|{ann@new} Bob|{bob@old} Cleo|{cleo@new} Finn|{finn@new}'
    fi
  done
  cd "$old"
}

test_version() {
  LABEL="migrate postgres $1"
  start "migrate$1" -p 127.0.0.1::5432 -e POSTGRES_PASSWORD=pass -v "$HERE:/migrate:ro" "postgres:$1-alpine"
  C=$CONTAINER
  until_ok 60 docker exec "$C" psql -h 127.0.0.1 -U postgres -c 'select 1'
  U="postgres://postgres:pass@localhost:$(port 5432)"
  sql() { docker exec -i "$C" psql -U postgres -X -A -t -q -v ON_ERROR_STOP=1 "$@"; }
  sql -c 'CREATE DATABASE model'
  project "$WORK/project$1"
  git show HEAD~5:schema.drn >"$WORK/first.drn"
  for part in ${PARTS:-under_load there_and_back held interrupted by_hand rehearsed twice example}; do $part "$1"; done
}

for v in ${*:-9.6 13 16 18 19}; do test_version "$v"; done
finish
