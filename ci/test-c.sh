#!/usr/bin/env bash
# Compiles and runs the C example against an unpacked C library.
#
#   ci/test-c.sh dist/libdrain-VERSION-TARGET
set -euo pipefail
pkg=$(cd "$1" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export DRAIN_CACHE="$work/cache"
python3 - "$work/app.db" <<'P'
import sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute("CREATE TABLE t(x)")
db.executemany("INSERT INTO t VALUES (?)", [(i,) for i in range(1000)])
db.commit()
P

flags="-std=c99 -pedantic -Wall -Wextra -Werror -I$pkg/include"
cc $flags "$pkg/backup.c" -o "$work/shared" -L"$pkg/lib" -ldrain_c -Wl,-rpath,"$pkg/lib"
cc $flags "$pkg/backup.c" -o "$work/static" "$pkg/lib/libdrain_c.a" -lpthread -ldl -lm
echo '#include "drain.h"' >"$work/cxx.cpp"
c++ -fsyntax-only -Wall -Werror -I"$pkg/include" "$work/cxx.cpp"

for kind in shared static; do
    "$work/$kind" "$work/app.db" "$work/$kind-backups" | grep -q '"mode":"incremental"'
    ls "$work/$kind-backups/runs" | grep -q json
    if "$work/$kind" "$work/missing.db" "$work/none"; then
        echo "a missing database must fail" >&2
        exit 1
    fi
done
echo "C library works"
