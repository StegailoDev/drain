#!/bin/sh
# The Docker image in a network without internet: ci/live/image.sh IMAGE. Every command gets a
# container of its own.
export DRAIN="$0" # It is in the image.
. "$(dirname "$0")/common.sh"
IMAGE=$1
LABEL=image
N=drain-live-$$
V=drain-live-$$
docker network create --internal $N >/dev/null
docker volume create $V >/dev/null
trap 'cleanup; docker network rm $N >/dev/null; docker volume rm $V >/dev/null' EXIT
d() { docker run --rm --network $N -v $V:/backups "$IMAGE" "$@"; }
db() { # NAME, arguments of docker run
  name=$1
  shift
  start "$name" --network $N --network-alias "$name" "$@"
}
round() { # WHAT FROM TO
  works "$1 backup" d backup "$2" "/backups/$1" --incremental
  works "$1 restore" d restore "/backups/$1" "$3"
}

for v in 9.6 13 16 19; do db "pg$v" -e POSTGRES_PASSWORD=x "postgres:$v-alpine"; done
# This one is for x86-64 only.
case $(uname -m) in x86_64) old=5.7 ;; *) old= ;; esac
for v in $old 8.4 9; do db "mysql$v" -e MYSQL_ROOT_PASSWORD=x "mysql:$v"; done
for v in 10.6 12; do db "mariadb$v" -e MARIADB_ROOT_PASSWORD=x "mariadb:$v"; done
db mongo mongo:8
db redis redis:8
db s3 -e ROOT_ACCESS_KEY=test -e ROOT_SECRET_KEY=testtest1 --tmpfs /data --entrypoint sh \
  versity/versitygw:latest -c 'mkdir -p /data/bucket && exec versitygw --port :9000 posix /data'
c() { docker exec "drain-live-$1-$$" sh -c "$2"; }

fails "there is no internet" connection d check postgres://x@example.com/x

for v in 9.6 13 16 19; do
  until_ok 90 c "pg$v" 'psql -h 127.0.0.1 -U postgres -c "select 1"'
  c "pg$v" 'psql -qU postgres -c "CREATE TABLE t AS SELECT 7 AS seven" -c "CREATE DATABASE copy"'
  round "pg$v" "postgres://postgres:x@pg$v/postgres" "postgres://postgres:x@pg$v/copy"
  same "pg$v data" 7 "$(c "pg$v" 'psql -qAtU postgres -d copy -c "SELECT * FROM t"')"
done
for v in ${old:+mysql$old} mysql8.4 mysql9 mariadb10.6 mariadb12; do
  case $v in mysql*) sql="mysql -h127.0.0.1 -uroot -px -N" ;; *) sql="mariadb -h127.0.0.1 -uroot -px -N" ;; esac
  until_ok 120 c $v "$sql -e 'select 1'"
  c $v "$sql -e 'CREATE DATABASE shop; CREATE TABLE shop.t AS SELECT 7 AS seven; CREATE DATABASE copy'" 2>/dev/null
  round $v "${v%%[0-9]*}://root:x@$v/shop" "${v%%[0-9]*}://root:x@$v/copy"
  same "$v data" 7 "$(c $v "$sql -e 'SELECT * FROM copy.t'" 2>/dev/null)"
done
until_ok 60 c mongo 'mongosh --quiet --eval "db.version()"'
c mongo 'mongosh --quiet shop --eval "db.t.insertOne({seven: 7})"' >/dev/null
round mongo mongodb://mongo/shop mongodb://mongo/copy
same "mongo data" 7 "$(c mongo 'mongosh --quiet copy --eval "db.t.findOne().seven"')"
c redis 'redis-cli SET seven 7' >/dev/null
works "redis backup" d backup redis://redis /backups/redis

pg=postgres://postgres:x@pg16/postgres
s3="--s3-endpoint http://s3:9000 --s3-region us-east-1"
works "S3, with everything from the environment" docker run --rm --network $N -e URL=$pg -e AWS_ACCESS_KEY_ID=test \
  -e AWS_SECRET_ACCESS_KEY=testtest1 "$IMAGE" backup env:URL s3://bucket/shop $s3
works "another user, and nothing to write to" docker run --rm --network $N --user 1234:1234 --read-only --tmpfs /tmp --tmpfs /cache \
  -e AWS_ACCESS_KEY_ID=test -e AWS_SECRET_ACCESS_KEY=testtest1 "$IMAGE" backup $pg s3://bucket/user $s3
works "a dump to stdout" sh -c "docker run --rm --network $N $IMAGE dump $pg --format sql --compress none >$WORK/dump.sql"
grep -q 'CREATE TABLE public.t' "$WORK/dump.sql" && ok "it is one" || bad "it is none"
works "ssh" docker run --rm --entrypoint ssh "$IMAGE" -V
if docker run --rm --network $N "$IMAGE" backup postgres://postgres:wrong@pg16/postgres /tmp/x >/dev/null 2>&1; then
  bad "exit status"
else same "exit status" 1 $?; fi

# docker stop sends SIGTERM to the first process, which has to care for itself.
c pg16 'psql -qU postgres -c "CREATE TABLE big AS SELECT repeat(md5(i::text), 20) FROM generate_series(1, 200000) i"'
name=drain-live-stop-$$
STARTED="$STARTED $name"
docker run -d --name $name --network $N -v $V:/backups "$IMAGE" backup $pg /backups/stop --compress none --bwlimit 1M >/dev/null
sleep 3
before=$(date +%s)
docker stop -t 20 $name >/dev/null
[ $(($(date +%s) - before)) -lt 8 ] && ok "stops" || bad "does not stop"
same "its exit status" 130 "$(docker inspect -f '{{.State.ExitCode}}' $name)"
same "and leaves nothing" 0 "$(docker run --rm -v $V:/backups --entrypoint find "$IMAGE" /backups/stop -type f | wc -l)"
finish
