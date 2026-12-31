#!/bin/sh
# ci/live/mysql.sh mysql:VERSION | mariadb:VERSION
. "$(dirname "$0")/common.sh"
LABEL="$1"
certificates "$WORK/tls"
start "$(echo "$1" | tr : -)" -p 127.0.0.1::3306 -e MYSQL_ROOT_PASSWORD='p@ss/w:rd' -e MARIADB_ROOT_PASSWORD='p@ss/w:rd' \
  -v "$WORK/tls:/tls:ro" "$1" \
  --ssl-ca=/tls/ca.crt --ssl-cert=/tls/server.crt --ssl-key=/tls/server.key --log-bin-trust-function-creators=1
C=$CONTAINER
client=mysql
case $1 in mariadb*) client=mariadb ;; esac
sql() { docker exec -i -e MYSQL_PWD='p@ss/w:rd' "$C" $client -h127.0.0.1 -uroot -N --default-character-set=utf8mb4 "$@"; }
until_ok 90 sql -e 'select 1'
P=$(port 3306)
U="${1%%:*}://root:p%40ss%2Fw%3Ard@localhost:$P"

sql <<'SQL'
CREATE DATABASE shop CHARACTER SET utf8mb4 COLLATE utf8mb4_bin;
CREATE DATABASE `odd na/me`;
USE shop;
CREATE TABLE n(i int PRIMARY KEY);
INSERT INTO n VALUES (0),(1),(2),(3),(4),(5),(6),(7),(8),(9);
CREATE TABLE items(id int AUTO_INCREMENT PRIMARY KEY, name varchar(200), data varbinary(100), at timestamp NULL, INDEX(name));
INSERT INTO items(name, data, at) SELECT CONCAT(SHA2(a.i*10000+b.i*1000+c.i*100+d.i*10+e.i, 256), '\n''"\\ й 😀'), UNHEX(SHA2(e.i, 256)), '2024-01-02 03:04:05'
  FROM n a, n b, n c, n d, n e WHERE a.i < 5;
CREATE VIEW v AS SELECT count(*) AS c FROM items;
DELIMITER //
CREATE TRIGGER t BEFORE UPDATE ON items FOR EACH ROW BEGIN SET NEW.name = 'x;'; END//
CREATE FUNCTION f(x int) RETURNS int DETERMINISTIC BEGIN RETURN x * 2; END//
CREATE PROCEDURE p() BEGIN SELECT 1; END//
CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO BEGIN DELETE FROM items WHERE id < 0; END//
DELIMITER ;
CREATE USER plain@'%' IDENTIFIED BY 'x';
GRANT SELECT, SHOW VIEW, TRIGGER ON shop.* TO plain@'%';
SQL
sum() {
  sql "$1" -e "SET SESSION group_concat_max_len=100000000; SELECT SHA2(GROUP_CONCAT(CONCAT_WS('|',id,name,HEX(data),at) ORDER BY id), 256) FROM items; SELECT c, f(21) FROM v;
    SELECT count(*) FROM information_schema.triggers WHERE trigger_schema='$1'; SELECT count(*) FROM information_schema.events WHERE event_schema='$1';
    SELECT count(*) FROM information_schema.routines WHERE routine_schema='$1'; SELECT default_collation_name FROM information_schema.schemata WHERE schema_name='$1'"
}
before=$(sum shop)

works "check" "$DRAIN" check "$U/shop"
works "backup" "$DRAIN" backup "$U/shop" "$WORK/a"
works "restore" "$DRAIN" restore "$WORK/a" "$U/r"
same "the same contents" "$before" "$(sum r)"
fails "restore over data" conflict "$DRAIN" restore "$WORK/a" "$U/r"
sql r -e 'DELETE FROM items; CREATE TABLE left_over(x int)'
works "replace" "$DRAIN" restore "$WORK/a" "$U/r" --replace
same "is replaced" "$before" "$(sum r)"
same "nothing is left over" 0 "$(sql -e "SELECT count(*) FROM information_schema.tables WHERE table_schema='r' AND table_name='left_over'")"

works "incremental" "$DRAIN" backup "$U/shop" "$WORK/i" --incremental
first=$(stored "$WORK/i")
works "nothing new" "$DRAIN" backup "$U/shop" "$WORK/i" --incremental
again=$(stored "$WORK/i")
[ $((again * 20)) -lt "$first" ] && ok "$first bytes, then $again" || bad "$first bytes, then $again"
sql shop -e "INSERT INTO items(name) SELECT CONCAT('new', a.i, b.i, c.i) FROM n a, n b, n c WHERE a.i < 5"
works "1 % new" "$DRAIN" backup "$U/shop" "$WORK/i" --incremental
third=$(stored "$WORK/i")
[ $((third * 4)) -lt "$first" ] && ok "then $third" || bad "then $third"
works "restore the last one" "$DRAIN" restore "$WORK/i" "$U/ri"
same "incremental" "$(sum shop)" "$(sum ri)"

works "all databases" "$DRAIN" backup "$U" "$WORK/all"
works "one of them" "$DRAIN" restore "$WORK/all" "$U/odd2" --database "odd na/me"
works "only one table" "$DRAIN" dump "$U/shop" "$WORK/n.sql" --table n
grep -q items "$WORK/n.sql" && bad "other tables too" || ok "only that"
works "without a table" "$DRAIN" dump "$U/shop" "$WORK/x.sql" --exclude-table items
grep -q 'INTO `items`' "$WORK/x.sql" && bad "the table is there" || ok "it is left out"
works "a user with few rights" "$DRAIN" dump "${1%%:*}://plain:x@localhost:$P/shop" "$WORK/few.sql"

fails "wrong password" authentication "$DRAIN" backup "${1%%:*}://root:no@localhost:$P/shop" "$WORK/none"
fails "no such database" not_found "$DRAIN" backup "$U/nothing" "$WORK/none"
fails "no such server" connection "$DRAIN" backup "mysql://root@localhost:1/x" "$WORK/none"

for mode in disable prefer require verify-ca; do
  works "sslmode=$mode" "$DRAIN" check "$U/shop?sslmode=$mode&sslrootcert=$WORK/tls/ca.crt"
done
"$DRAIN" check "$U/shop?sslmode=require" --json | grep -q '"tls":"TLS' && ok "with TLS" || bad "without TLS"
"$DRAIN" check "$U/shop?sslmode=disable" --json | grep -q '"tls":null' && ok "without TLS" || bad "with TLS"
works "sslmode=verify-full" "$DRAIN" backup "$U/shop?sslmode=verify-full&sslrootcert=$WORK/tls/ca.crt" "$WORK/tlsb"
fails "another certificate" connection "$DRAIN" check "$U/shop?sslmode=verify-full&sslrootcert=$WORK/tls/other.crt"
# For names of this computer, clients of MariaDB do not look at the name.
ip=$(docker exec "$C" tail -1 /etc/hosts | cut -f1)
fails "another name" connection "$DRAIN" check "$(echo "$U" | sed "s/@localhost.*/@$ip/")/shop?sslmode=verify-full&sslrootcert=$WORK/tls/ca.crt"
works "in the container" "$DRAIN" backup "$(echo "$U" | sed 's/:[0-9]*$//')/shop" "$WORK/cont" --container "$C"

"$DRAIN" backup "$U/shop" "$WORK/ps" --compress zstd:19 >/dev/null 2>&1 &
pid=$!
until_ok 20 sh -c 'ps ax -o args | grep -v grep | grep -q "dump.*--single-transaction"'
ps ax -o args | grep -v grep | grep -- --single-transaction | grep -q 'p@ss\|p%40ss' && bad "the password is visible" || ok "no password in ps"
wait $pid || bad "the last backup"
finish
