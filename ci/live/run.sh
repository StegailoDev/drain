#!/bin/sh
# Tests all versions of all databases, several at the same time: ci/live/run.sh [NAME…]
cd "$(dirname "$0")/../.."
export DRAIN_CACHE=${DRAIN_CACHE:-$(mktemp -d)}
log=$(mktemp -d)
pids=""
for t in ${*:-postgres:9.6 postgres:13 postgres:16 postgres:18}; do
  (sh "ci/live/${t%%:*}.sh" "${t#*:}" >"$log/$t" 2>&1; echo $? >"$log/$t.code") &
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
