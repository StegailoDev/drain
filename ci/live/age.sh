#!/bin/sh
# Files of drain and of the official age, in both directions: ci/live/age.sh -. Needs a
# static drain.
. "$(dirname "$0")/common.sh"
LABEL=age
start age -v "$DRAIN:/bin/drain:ro" golang:1-trixie sh -c '
  go install filippo.io/age/cmd/age@latest && go install filippo.io/age/cmd/age-keygen@latest && touch /ready; sleep 600'
C=$CONTAINER
in_c() { docker exec -w /tmp "$C" sh -c "$1"; }
until_ok 120 in_c 'test -e /ready'
in_c 'python3 -c "
import sqlite3
db = sqlite3.connect(\"app.db\"); db.execute(\"CREATE TABLE t(x)\"); db.executemany(\"INSERT INTO t VALUES (?)\", [(i,) for i in range(50000)]); db.commit()"
  drain dump app.db plain.sql
  age-keygen -o old.key 2>/dev/null; age-keygen -y old.key >old.pub
  age-keygen -pq -o new.key 2>/dev/null; age-keygen -y new.key >new.pub
  drain keygen own.key >own.pub'
for key in old new own; do
  works "$key key: drain encrypts" in_c "drain dump app.db $key.sql.zst.age --encrypt-to file:$key.pub"
  works "$key key: age decrypts" in_c "age -d -i $key.key -o $key.sql.zst $key.sql.zst.age"
  works "$key key: age encrypts" in_c "age -r \$(grep -v '^#' $key.pub | tail -1) -o $key.age plain.sql"
  works "$key key: drain restores" in_c "drain restore $key.age $key.db --identity $key.key && drain dump $key.db $key.sql && cmp plain.sql $key.sql"
done
works "password: drain encrypts" in_c "drain dump app.db p.sql.age --password secret"
works "password: age decrypts" in_c "(sleep 1; echo secret; sleep 3) | script -qec 'age -d -o p.sql p.sql.age' /dev/null; cmp plain.sql p.sql"
works "password: age encrypts" in_c "(sleep 1; echo secret; sleep 1; echo secret; sleep 3) | script -qec 'age -p -o q.age plain.sql' /dev/null; test -s q.age"
works "password: drain restores" in_c "drain restore q.age q.db --password secret && drain dump q.db q.sql && cmp plain.sql q.sql"
finish
