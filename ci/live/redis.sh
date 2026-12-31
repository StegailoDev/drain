#!/bin/sh
# ci/live/redis.sh IMAGE:VERSION
. "$(dirname "$0")/common.sh"
LABEL="$1"
certificates "$WORK/tls"
image=$1
server=redis-server cli=redis-cli scheme=redis
case $1 in valkey*) server=valkey-server cli=valkey-cli scheme=valkey ;; esac
id=$(echo "$1" | tr -c 'a-z0-9\n' -)
begin() { # NAME
  start "$id-$1" -p 127.0.0.1::6379 -p 127.0.0.1::6380 -v "$WORK/tls:/tls:ro" "$image" $server --requirepass 'p@ss/w:rd' \
    --tls-port 6380 --tls-cert-file /tls/server.crt --tls-key-file /tls/server.key --tls-ca-cert-file /tls/ca.crt \
    --tls-auth-clients no --save '' --repl-diskless-sync-delay 0
  until_ok 30 docker exec "$CONTAINER" $cli -a 'p@ss/w:rd' ping
}
begin a
A=$CONTAINER
U="$scheme://:p%40ss%2Fw%3Ard@localhost:$(port 6379)"
T="${scheme}s://:p%40ss%2Fw%3Ard@localhost:$(port 6380)"
begin b
B=$CONTAINER
V="$scheme://:p%40ss%2Fw%3Ard@localhost:$(port 6379)"
in_a() { docker exec -i "$A" $cli -a 'p@ss/w:rd' --no-auth-warning "$@"; }
in_b() { docker exec -i "$B" $cli -a 'p@ss/w:rd' --no-auth-warning "$@"; }
major=$(in_a INFO server | sed -n 's/^redis_version:\([0-9]*\).*/\1/p')

in_a EVAL "
  for i = 1, 30000 do redis.call('SET', 'string:' .. i, redis.sha1hex(i)) end
  for i = 1, 3000 do
    redis.call('RPUSH', 'list:big', 'v' .. i, string.rep('abc', i % 100)); redis.call('SADD', 'set:big', 'm' .. i); redis.call('SADD', 'set:int', i * 1000)
    redis.call('HSET', 'hash:big', 'f' .. i, string.rep('z', i % 200)); redis.call('ZADD', 'zset:big', i * 0.37, 'm' .. i)
  end
  redis.call('SET', 'number', 12345); redis.call('SET', 'negative', -7); redis.call('SET', 'long', string.rep('x', 5000)); redis.call('SET', 'empty', '')
  redis.call('SET', string.rep('key', 50), 'a packed name'); redis.call('SET', '1234567', 'a number as name')
  redis.call('RPUSH', 'list:small', 1, 'two', 3); redis.call('SADD', 'set:small', 'a', 'b'); redis.call('SADD', 'set:ints', 1, 2, 3)
  redis.call('HSET', 'hash:small', 'a', 1); redis.call('ZADD', 'zset:small', '-inf', 'x', '+inf', 'y', 1.5, 'z')
  redis.call('PFADD', 'hll', 'a', 'b', 'c'); redis.call('GEOADD', 'geo', 13.4, 52.5, 'berlin')
  redis.call('SET', 'later', 'x', 'EX', 100000); redis.call('SET', 'soon', 'x', 'EX', 1)
  return 1" 0 >/dev/null
for i in 1 2 3; do in_a XADD stream '*' "f$i" "v$i" >/dev/null; done
in_a XGROUP CREATE stream group 0 >/dev/null
in_a XREADGROUP GROUP group consumer COUNT 2 STREAMS stream '>' >/dev/null
printf 'binary\000\r\n\377' | in_a -x SET binary >/dev/null
in_a -n 3 SET third yes >/dev/null
if [ "$major" -ge 7 ]; then
  printf '#!lua name=lib\nredis.register_function("double", function(k, a) return a[1] * 2 end)' | in_a -x FUNCTION LOAD >/dev/null
fi
expiring=0
if in_a HSET hash:ttl a 1 b 2 >/dev/null && in_a HPEXPIRE hash:ttl 100000000 FIELDS 1 a 2>&1 | grep -q '^1$'; then
  expiring=1
  in_a EVAL "for i = 1, 2000 do redis.call('HSET', 'hash:ttl2', 'f' .. i, string.rep('v', 70)) end return 1" 0 >/dev/null
  in_a HEXPIRE hash:ttl2 100000 FIELDS 2 f1 f2 >/dev/null
fi
# Values that only the newest have.
new=0
if [ "$scheme" = redis ] && in_a CONFIG SET hash-max-template-entries 128 | grep -q OK; then
  new=1
  in_a CONFIG SET hash-min-template-entries 1 bitmap-default-roaring yes >/dev/null
  in_a EVAL "for i = 1, 500 do redis.call('HSET', 'same:' .. i, 'name', 'n' .. i, 'size', i); redis.call('HSET', 'large:' .. i % 5, 'name', string.rep('n', 9000), 'size', i) end" 0 >/dev/null
  in_a ARSET array 0 one two 3 4.5 >/dev/null
  in_a ARSET array 100000 far >/dev/null
  in_a SADD members a b c >/dev/null
  in_a SEXPIRE members 100000 MEMBERS 1 a >/dev/null
  in_a SETBIT bits 1000000 1 >/dev/null
fi
news() { $1 EVAL "return cjson.encode({redis.call('ARSCAN', 'array', 0, 1000000), redis.call('BITCOUNT', 'bits'), redis.call('STRLEN', 'bits'), redis.call('SMEMBERS', 'members')})" 0; $1 OBJECT ENCODING same:1; }
sleep 1.2
# DEBUG DIGEST would do, but is not allowed everywhere.
sum() { # in_a|in_b [DATABASE]
  $1 -n "${2:-0}" EVAL "
    local keys = redis.call('KEYS', '*'); table.sort(keys); local sum = ''
    for _, k in ipairs(keys) do
      local t = redis.call('TYPE', k).ok; local v
      if t == 'string' then v = redis.call('GET', k)
      elseif t == 'list' then v = table.concat(redis.call('LRANGE', k, 0, -1), ',')
      elseif t == 'set' then v = redis.call('SMEMBERS', k); table.sort(v); v = table.concat(v, ',')
      elseif t == 'zset' then v = table.concat(redis.call('ZRANGE', k, 0, -1, 'WITHSCORES'), ',')
      elseif t == 'hash' then local f = redis.call('HKEYS', k); table.sort(f); v = ''; for _, n in ipairs(f) do v = v .. n .. '=' .. redis.call('HGET', k, n) .. ',' end
      elseif t == 'stream' then v = cjson.encode(redis.call('XRANGE', k, '-', '+')) .. cjson.encode(redis.call('XPENDING', k, 'group', '-', '+', 10)[1][1]) end
      sum = redis.sha1hex(sum .. k .. t .. v .. (redis.call('TTL', k) > 0 and 'ttl' or ''))
    end
    return #keys .. ' ' .. sum" 0
}
before="$(sum in_a) $(sum in_a 3)"

works "check" "$DRAIN" check "$U"
for format in rdb resp; do
  works "backup $format" "$DRAIN" backup "$U" "$WORK/$format" --format $format
  works "restore $format" "$DRAIN" restore "$WORK/$format" "$V"
  same "$format has the same contents" "$before" "$(sum in_b) $(sum in_b 3)"
  fails "restore over data" conflict "$DRAIN" restore "$WORK/$format" "$V"
  in_b SET left over >/dev/null
  works "replace $format" "$DRAIN" restore "$WORK/$format" "$V" --replace
  same "$format is replaced" "$before" "$(sum in_b) $(sum in_b 3)"
  [ $expiring = 0 ] || same "fields expire" "$(in_a HTTL hash:ttl FIELDS 2 a b | sed 's/[0-9]*$//')" "$(in_b HTTL hash:ttl FIELDS 2 a b | sed 's/[0-9]*$//')"
  [ $new = 0 ] || same "new kinds of values" "$(news in_a)" "$(news in_b)"
  if [ "$major" -ge 7 ] && [ $format = rdb ]; then same "functions" 42 "$(in_b FCALL double 0 21)"; fi
  in_b FLUSHALL >/dev/null
done
works "rdb as a file" "$DRAIN" restore "$WORK/rdb" "$WORK/dump.rdb"
check=redis-check-rdb
case $1 in valkey*) check=valkey-check-rdb ;; esac
docker cp "$WORK/dump.rdb" "$B:/tmp/dump.rdb" >"$WORK/out" 2>&1 && docker exec "$B" $check /tmp/dump.rdb >"$WORK/out" 2>&1 && ok "$check reads it" || bad "$check reads it"
works "commands as a file" "$DRAIN" restore "$WORK/resp" "$WORK/dump.resp"
in_b --pipe <"$WORK/dump.resp" >"$WORK/out" 2>&1 && grep -q 'errors: 0' "$WORK/out" && ok "--pipe reads it" || bad "--pipe reads it"
same "--pipe" "$before" "$(sum in_b) $(sum in_b 3)"

works "one database" "$DRAIN" backup "$U/3" "$WORK/three"
works "into another" "$DRAIN" restore "$WORK/three" "$V/5"
same "is there" "$(sum in_a 3)" "$(sum in_b 5)"
fails "several into one" usage "$DRAIN" restore "$WORK/rdb" "$V/6"

for format in rdb resp; do
  works "incremental $format" "$DRAIN" backup "$U" "$WORK/i$format" --incremental --format $format
  first=$(stored "$WORK/i$format")
  works "nothing new" "$DRAIN" backup "$U" "$WORK/i$format" --incremental --format $format
  again=$(stored "$WORK/i$format")
  [ $((again * 4)) -lt "$first" ] && ok "$format: $first bytes, then $again" || bad "$format: $first bytes, then $again"
done

fails "wrong password" authentication "$DRAIN" backup "$scheme://:no@localhost:${U##*:}" "$WORK/none"
fails "no password" authentication "$DRAIN" backup "$scheme://localhost:${U##*:}" "$WORK/none"
fails "no such server" connection "$DRAIN" backup "$scheme://localhost:1" "$WORK/none"
works "TLS, verify-full" "$DRAIN" backup "$T?sslrootcert=$WORK/tls/ca.crt" "$WORK/tlsb"
works "TLS, require" "$DRAIN" check "$T?sslmode=require"
fails "unknown certificate" connection "$DRAIN" check "$T"
fails "another certificate" connection "$DRAIN" check "$T?sslrootcert=$WORK/tls/other.crt"
byip=$(echo "$T" | sed 's/@localhost/@127.0.0.1/')
fails "another name" connection "$DRAIN" check "$byip?sslrootcert=$WORK/tls/ca.crt"
works "another name, verify-ca" "$DRAIN" check "$byip?sslmode=verify-ca&sslrootcert=$WORK/tls/ca.crt"
[ "$FAILED" = 0 ] || docker logs "$A" 2>&1 | tail -30
finish
