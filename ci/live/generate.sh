#!/bin/sh
# ci/live/generate.sh ORM…: the code is checked by the tools it is for, and makes a
# database that is what drain says. Needs the example `code` beside drain. Packages
# are kept in $GENERATE_CACHE, if that is set.
. "$(dirname "$0")/common.sh"
HERE=$(readlink -f "$(dirname "$0")")
CODE=${GENERATE_CODE:-$(dirname "$DRAIN")/examples/code}
VERSION=${POSTGRES:-18}
CACHE=${GENERATE_CACHE:-$WORK/packages}

tool() { # IMAGE COMMAND: in the directory of this target, beside the database
  image=$1
  shift
  docker run --rm --network "container:$C" -v "$DIR:/work" -v "$CACHE/$orm:/cache" -v "$HERE/generate:/tests:ro" \
    -w /work -e "DATABASE_URL=postgres://postgres:pass@localhost:5432/made$QUERY" -e HOME=/cache/home \
    "$image" sh -euc "$*"
}

drizzle() {
  node="node:24-slim"
  works "install" tool $node 'cd /cache && cp /tests/drizzle/package.json . && npm install --no-audit --no-fund --silent'
  works "generate" "$DRAIN" generate "$U/one" --orm drizzle --out "$DIR/schema.ts"
  cp "$HERE"/generate/drizzle/* "$DIR"
  works "types" tool $node 'ln -sfn /cache/node_modules node_modules; npx tsc --noEmit -p .'
  works "drizzle-kit" tool $node 'npx drizzle-kit export --dialect postgresql --schema schema.ts >made.sql'
  # It has to be there for what drizzle-kit needs; and drain has warned about the quotes.
  sed -i -e 's/^CREATE SCHEMA "/CREATE SCHEMA IF NOT EXISTS "/' -e 's/"app\.point"/app.point/' "$DIR/made.sql"
  works "makes a database" sql -d made --single-transaction -f - <"$DIR/made.sql"
}

prisma() {
  # It needs OpenSSL, which the small image does not have.
  node="node:24"
  QUERY='?schema=public'
  works "install" tool $node 'cd /cache && cp /tests/prisma/package.json . && npm install --no-audit --no-fund --silent'
  works "generate" "$DRAIN" generate "$U/one" --orm prisma --out "$DIR/schema.prisma"
  cp "$HERE"/generate/prisma/* "$DIR"
  works "validate" tool $node 'ln -sfn /cache/node_modules node_modules; npx prisma validate'
  cp "$DIR/schema.prisma" "$WORK/before.prisma"
  works "format" tool $node 'npx prisma format'
  works "was formatted already" diff "$WORK/before.prisma" "$DIR/schema.prisma"
  works "makes a client" tool $node 'npx prisma generate'
  works "types" tool $node 'npx tsc --noEmit -p .'
  works "prisma migrate diff" tool $node 'npx prisma migrate diff --from-empty --to-schema schema.prisma --script >made.sql'
  works "makes a database" sql -d made --single-transaction -f - <"$DIR/made.sql"
}

sqlalchemy() {
  python="python:3-slim"
  works "install" tool $python '[ -d /cache/v ] || python -m venv /cache/v; /cache/v/bin/pip install -q -r /tests/sqlalchemy/requirements.txt'
  works "generate" "$DRAIN" generate "$U/one" --orm sqlalchemy --out "$DIR/models.py"
  cp "$HERE"/generate/sqlalchemy/* "$DIR"
  works "types" tool $python '/cache/v/bin/mypy --strict --show-traceback models.py use.py'
  works "makes a database" tool $python '/cache/v/bin/python make.py'
}

gorm() {
  go="golang:1-trixie"
  mkdir -p "$DIR/models"
  works "generate" "$DRAIN" generate "$U/one" --orm gorm --out "$DIR/models/models.go"
  cp "$HERE"/generate/gorm/* "$DIR"
  works "build" tool $go 'export GOMODCACHE=/cache/mod GOCACHE=/cache/build; go mod tidy && go vet ./... && go build -o made .'
  works "has the form of gofmt" tool $go 'gofmt -d models | tee /dev/stderr | wc -l | grep -qx 0'
  works "makes a database" tool $go './made make'
}

sqlx() {
  rust="rust:1-slim"
  mkdir -p "$DIR/src"
  works "generate" "$DRAIN" generate "$U/one" --orm sqlx --out "$DIR/src/schema.rs"
  [ -f "$DIR/src/schema_queries.rs" ] && ok "functions" || bad "functions"
  cp "$HERE/generate/sqlx/Cargo.toml" "$DIR" && cp "$HERE/generate/sqlx/main.rs" "$DIR/src"
  works "build" tool $rust 'CARGO_HOME=/cache/home CARGO_TARGET_DIR=/cache/target cargo build --quiet && cp /cache/target/debug/rows .'
}

use() { # the code with rows in the first database
  QUERY=
  sql -c 'DROP DATABASE IF EXISTS made' -c 'CREATE DATABASE made TEMPLATE one'
  case $orm in
    drizzle) tool node:24-slim 'node use.ts' ;;
    prisma) tool node:24 'node use.ts' ;;
    sqlalchemy) tool python:3-slim '/cache/v/bin/python use.py' ;;
    gorm) tool golang:1-trixie './made use' ;;
    sqlx) tool rust:1-slim './rows' ;;
  esac
}

test_orm() {
  orm=$1 LABEL="generate $1" DIR=$WORK/$1 QUERY=
  mkdir -p "$DIR" "$CACHE/$orm"
  start "generate-$orm" -p 127.0.0.1::5432 -e POSTGRES_PASSWORD=pass "postgres:$VERSION-alpine"
  C=$CONTAINER
  until_ok 60 docker exec "$C" psql -h 127.0.0.1 -U postgres -c 'select 1'
  U="postgres://postgres:pass@localhost:$(port 5432)"
  sql() { docker exec -i "$C" psql -U postgres -X -A -t -q -v ON_ERROR_STOP=1 "$@"; }
  sql -c 'CREATE DATABASE one' -c 'CREATE DATABASE made'
  sql -d one <"$HERE/schema/base.sql"
  for since in 10 12 15 18; do
    [ "${VERSION%%.*}" -lt $since ] || sql -d one <"$HERE/schema/since-$since.sql"
  done
  # Prisma does not double the quotes in a name.
  sql -d one -c 'ALTER TABLE "odd one"."My Table" RENAME "a ""b" TO "a b"'
  "$DRAIN" init "$U/one" "$WORK/one.drn" -q 2>/dev/null
  "$CODE" "$orm" "$WORK/one.drn" "$DIR"
  [ "$orm" = sqlx ] || works "what it needs" sql -d made <"$DIR/before.sql"
  $orm
  if [ "$orm" != sqlx ]; then
    # Everything that is not the same is something that drain has said.
    works "the database is what drain says" "$DRAIN" diff "$DIR/expected.drn" "$U/made"
  fi
  works "reads and writes rows" use

  for file in "$DIR"/schema.ts "$DIR"/schema.prisma "$DIR"/models.py "$DIR"/models/models.go "$DIR"/src/schema.rs; do
    [ ! -f "$file" ] || break
  done
  again() { "$DRAIN" generate "$WORK/one.drn" --orm "$orm" --out "$file" "$@"; }
  works "the same from a file" again --check
  echo >>"$file"
  code=0
  again --check >/dev/null 2>&1 || code=$?
  same "--check ends with 3" 3 $code
  works "makes it new" again
  works "which is up to date" again --check
}

for o in ${*:-drizzle prisma sqlalchemy gorm sqlx}; do test_orm "$o"; done
finish
