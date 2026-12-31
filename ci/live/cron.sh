#!/bin/sh
# What two lines of a crontab do for four weeks: ci/live/cron.sh -.
. "$(dirname "$0")/common.sh"
LABEL=cron
python3 - "$WORK/app.db" <<'P'
import sqlite3, sys
db = sqlite3.connect(sys.argv[1]); db.execute("CREATE TABLE t(x)"); db.executemany("INSERT INTO t VALUES (?)", [("row %d" % i,) for i in range(20000)]); db.commit()
P
export DATABASE_URL="$WORK/app.db"
night=0
while [ $night -lt 28 ]; do
  python3 -c "import sqlite3, sys; db = sqlite3.connect(sys.argv[1]); db.execute('INSERT INTO t VALUES (?)', ('night $night',)); db.commit()" "$DATABASE_URL"
  if [ $((night % 7)) = 0 ]; then
    "$DRAIN" backup env:DATABASE_URL "$WORK/place" --full --keep 4 -q || bad "night $night"
  else
    "$DRAIN" backup env:DATABASE_URL "$WORK/place" --incremental --keep 14 -q || bad "night $night"
  fi
  night=$((night + 1))
done
list=$("$DRAIN" list "$WORK/place" --json)
same "full ones" 4 "$(echo "$list" | grep -c '"mode":"full"')"
same "incremental ones" 14 "$(echo "$list" | grep -c '"mode":"incremental"')"
for id in $(echo "$list" | sed 's/.*"id":"\([^"]*\)".*/\1/'); do
  "$DRAIN" verify "$WORK/place#$id" -q || bad "$id is damaged"
done
works "restore the newest" "$DRAIN" restore "$WORK/place" "$WORK/new.db"
same "all rows" 20028 "$(python3 -c "import sqlite3, sys; print(sqlite3.connect(sys.argv[1]).execute('SELECT count(*) FROM t').fetchone()[0])" "$WORK/new.db")"
finish
