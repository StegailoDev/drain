#!/bin/sh
# Tests all versions of all databases, several at the same time: ci/live/run.sh [NAME…]
cd "$(dirname "$0")/../.."
export DRAIN_CACHE=${DRAIN_CACHE:-$(mktemp -d)}
log=$(mktemp -d)
pids=""
name() { echo "$1" | tr / _; }
for t in ${*:-postgres:9.6 postgres:13 postgres:16 postgres:18 postgres:19 \
  archive:9.6 archive:13 archive:16 archive:18 archive:19 archive:9.6-19 archive:13-18 \
  schema:9.6 schema:13 schema:16 schema:18 schema:19 \
  migrate:9.6 migrate:13 migrate:16 migrate:18 migrate:19 \
  generate:drizzle generate:prisma generate:sqlalchemy generate:gorm generate:sqlx \
  mysql:mysql:5.7 mysql:mysql:8.0 mysql:mysql:8.4 mysql:mysql:9 mysql:mariadb:10.6 mysql:mariadb:11.8 mysql:mariadb:12 \
  mongodb:4.4 mongodb:7 mongodb:8 mongodb:9 redis:redis:6 redis:redis:7 redis:redis:8 redis:valkey/valkey:8 redis:valkey/valkey:9}; do
  (sh "ci/live/${t%%:*}.sh" "${t#*:}" >"$log/$(name "$t")" 2>&1; echo $? >"$log/$(name "$t").code") &
  pids="$pids $!"
done
wait $pids
code=0
for f in "$log"/*.code; do
  t=${f%.code}
  [ "$(cat "$f")" = 0 ] || code=1
  echo "$(basename "$t"): $(grep -c '^ok' "$t") ok, exit $(cat "$f")"
  grep -v '^ok' "$t"
done
rm -rf "${log:?}"
exit $code
