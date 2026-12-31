#!/bin/sh
# ci/live/mongodb.sh VERSION
. "$(dirname "$0")/common.sh"
LABEL="mongodb $1"
certificates "$WORK/tls"
start "mongo$1" -p 127.0.0.1::27017 -e MONGO_INITDB_ROOT_USERNAME=root -e MONGO_INITDB_ROOT_PASSWORD='p@ss/w:rd' \
  -v "$WORK/tls:/tls:ro" "mongo:$1" --tlsMode preferTLS --tlsCertificateKeyFile /tls/server.pem \
  --tlsCAFile /tls/ca.crt --tlsAllowConnectionsWithoutCertificates
C=$CONTAINER
shell=mongosh
docker exec "$C" sh -c 'command -v mongosh' >/dev/null || shell=mongo
js() { docker exec -i "$C" $shell --quiet -u root -p 'p@ss/w:rd' --authenticationDatabase admin 127.0.0.1/"$1" --eval "$2"; }
until_ok 90 js admin 'db.adminCommand("ping")'
P=$(port 27017)
H="mongodb://root:p%40ss%2Fw%3Ard@localhost:$P"
A="authSource=admin"

js shop 'for (let k = 0; k < 6; k++) { const a = []; for (let i = 0; i < 10000; i++) a.push({_id: k * 10000 + i, name: "item " + (k * 10000 + i) * 7919, at: new Date(1e12 + i), n: NumberLong(i), tags: ["a", {b: i}]}); db.items.insertMany(a) }
  db.items.createIndex({name: 1}, {unique: true}); db.createCollection("capped", {capped: true, size: 100000}); db.capped.insertOne({x: 1}); db.small.insertOne({x: 2})
  db.createView("v", "items", [{$match: {n: 1}}])' >/dev/null
js 'other' 'db.t.insertOne({x: 1})' >/dev/null
js shop 'db.createUser({user: "own", pwd: "x", roles: ["readWrite"]})' >/dev/null
sum() {
  js "$1" 'const h = db.runCommand({dbHash: 1}); print(h.collections.items, h.collections.small, h.collections.capped, db.items.getIndexes().length, db.v.countDocuments ? db.v.countDocuments({}) : 0, db.items.countDocuments({}))'
}
before=$(sum shop)

works "check" "$DRAIN" check "$H/shop?$A"
for format in archive bson; do
  works "backup $format" "$DRAIN" backup "$H/shop?$A" "$WORK/$format" --format $format
  works "restore $format" "$DRAIN" restore "$WORK/$format" "$H/r_$format?$A"
  same "$format has the same contents" "$before" "$(sum r_$format)"
  fails "restore over data" conflict "$DRAIN" restore "$WORK/$format" "$H/r_$format?$A"
  js r_$format 'db.items.deleteMany({n: {$gt: 5}})' >/dev/null
  works "replace $format" "$DRAIN" restore "$WORK/$format" "$H/r_$format?$A" --replace --jobs 4
  same "$format is replaced" "$before" "$(sum r_$format)"
done
works "a file of its own" "$DRAIN" dump "$H/shop?$A" "$WORK/x.archive.zst"
works "restore the file" "$DRAIN" restore "$WORK/x.archive.zst" "$H/r_file?$A"
same "the file" "$before" "$(sum r_file)"

works "incremental" "$DRAIN" backup "$H/shop?$A" "$WORK/i" --incremental
first=$(stored "$WORK/i")
works "nothing new" "$DRAIN" backup "$H/shop?$A" "$WORK/i" --incremental
again=$(stored "$WORK/i")
[ $((again * 10)) -lt "$first" ] && ok "$first bytes, then $again" || bad "$first bytes, then $again"
js shop 'const a = []; for (let i = 0; i < 600; i++) a.push({_id: 1e6 + i, name: "new " + i}); db.items.insertMany(a)' >/dev/null
works "1 % new" "$DRAIN" backup "$H/shop?$A" "$WORK/i" --incremental
third=$(stored "$WORK/i")
[ $((third * 4)) -lt "$first" ] && ok "then $third" || bad "then $third"
works "restore the last one" "$DRAIN" restore "$WORK/i" "$H/ri?$A"
same "incremental" "$(sum shop)" "$(sum ri)"

works "all databases and users" "$DRAIN" backup "$H" "$WORK/all" --globals
same "they have files of their own" 1 "$(ls "$WORK/all" | grep -c -- -other)"
works "one of them" "$DRAIN" restore "$WORK/all" "$H/o2?$A" --database other
js shop 'db.dropUser("own")' >/dev/null
works "all, again" "$DRAIN" restore "$WORK/all" "$H" --replace
works "the user is back" "$DRAIN" check "mongodb://own:x@localhost:$P/shop"
works "one collection" "$DRAIN" dump "$H/shop?$A" "$WORK/s.archive" --table small
works "without a collection" "$DRAIN" dump "$H/shop?$A" "$WORK/e.archive" --exclude-table items

fails "wrong password" authentication "$DRAIN" backup "mongodb://root:no@localhost:$P/shop?$A" "$WORK/none"
fails "no such database" not_found "$DRAIN" backup "$H/nothing?$A" "$WORK/none"
fails "no such server" connection "$DRAIN" backup "mongodb://localhost:1/x?serverSelectionTimeoutMS=2000" "$WORK/none"
works "TLS" "$DRAIN" check "$H/shop?$A&tls=true&tlsCAFile=$WORK/tls/ca.crt"
fails "another certificate" connection "$DRAIN" check "$H/shop?$A&tls=true&serverSelectionTimeoutMS=2000&tlsCAFile=$WORK/tls/other.crt"
fails "another name" connection "$DRAIN" check "$(echo "$H" | sed 's/@localhost/@127.0.0.1/')/shop?$A&tls=true&serverSelectionTimeoutMS=2000&tlsCAFile=$WORK/tls/ca.crt"
if docker exec "$C" sh -c 'command -v mongodump' >/dev/null; then
  works "in the container" "$DRAIN" backup "mongodb://root:p%40ss%2Fw%3Ard@localhost/shop?$A" "$WORK/cont" --container "$C"
fi

"$DRAIN" backup "$H/shop?$A" "$WORK/ps" --compress zstd:19 >/dev/null 2>&1 &
pid=$!
until_ok 20 sh -c 'ps ax -o args | grep -v grep | grep -q "mongodump.*--config"'
ps ax -o args | grep -v grep | grep mongodump | grep -q 'p@ss\|p%40ss\|w%3Ard' && bad "the password is visible" || ok "no password in ps"
wait $pid || bad "the last backup"
finish
