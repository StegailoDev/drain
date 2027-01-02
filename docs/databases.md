# Databases

| | URL | formats, the first is the default |
|---|---|---|
| PostgreSQL | `postgres://user@host/db` | `custom`, `directory`, `tar`, `basebackup`, `sql` |
| MySQL | `mysql://user@host/db` | `sql` |
| MariaDB | `mariadb://user@host/db` | `sql` |
| MongoDB | `mongodb://user@host/db`, `mongodb+srv://` | `archive`, `bson` |
| SQLite | `shop.db`, `sqlite:///srv/shop.db` | `db`, `sql` |
| Redis | `redis://host`, `rediss://host` with TLS | `rdb`, `resp` |
| Valkey | `valkey://host`, `valkeys://host` with TLS | `rdb`, `resp` |

Without a database in the URL, drain takes all databases of the server, each as a dump of
its own.

Read the notes on your database before you rely on its backups.

## Encrypted connections

PostgreSQL, MySQL, MariaDB, Redis and Valkey share the names of PostgreSQL. They go into the URL:

| parameter | |
|---|---|
| `sslmode=disable` | no TLS |
| `sslmode=prefer` | TLS if the server has it |
| `sslmode=require` | TLS, with whomever |
| `sslmode=verify-ca` | the certificate has to be from a known authority |
| `sslmode=verify-full` | and it has to be for this host |
| `sslrootcert=FILE` | the authority, if the system does not know it |
| `sslcert=FILE`, `sslkey=FILE` | a certificate of your own to log in with |

Use `verify-full` for everything that leaves your own network. MongoDB has its own names:
`tls=true`, `tlsCAFile`, `tlsCertificateKeyFile` and `tlsInsecure`.

With `--ssh user@host`, drain opens a tunnel, and the database needs to be reachable from that
computer only. The name in the certificate cannot be checked then, except by PostgreSQL.

## PostgreSQL

The parameters of the URL go to libpq, so all that it knows works: several hosts, sockets,
`service`, client certificates, `channel_binding`, `sslnegotiation`.

* `pg_dump` cannot read servers that are newer than itself. drain takes one of the server's
  version, or the next newer one.
* `custom` is what `pg_restore` reads. `sql` is text for `psql`.
* `directory` is the only format that is written by several `--jobs` at once.
* `basebackup` copies all files of the server with `pg_basebackup`. The user needs the
  `REPLICATION` right. It is restored into a directory, not into a running server.
* `--globals` adds roles and tablespaces. If the user may not read their passwords, as in most
  clouds, drain says so and leaves them out.
* `drain init`, `diff` and `generate` work with its [schema](schemas.md).
* `--replace` drops all schemas of the database first. This and the restore are one
  transaction, so if it fails, the old data is still there. With several `--jobs`, it is not.

## MySQL and MariaDB

* drain reads version and kind from the server, so `mysql://` and `mariadb://` mean the same. It uses the
  tools of the same series, because dumps between series are not always understood.
* The dump is one transaction, without locks. That holds for InnoDB; other tables may change
  while they are read.
* Procedures, triggers and events are included. If the user may not see events, drain says
  so and goes on without them.
* A dump of MariaDB does not always fit MySQL, as some of its collations do not exist there.

## MongoDB

* drain uses `mongodump` and `mongorestore`, for servers older than 4.2 in version 100.9.
* The databases are read one after the other. For one moment for all of them, a replica set can
  add its oplog: `--tool-arg --oplog`.
* `--globals` adds users and roles, which are in the database `admin`.
* `--replace` drops the collections that are in the backup. Others stay.
* A sharded cluster is read through `mongos` and is not a snapshot of one moment.
* As everywhere with MongoDB, the database in the URL is also where the user is looked for. If
  that is another one, add it: `mongodb://user@host/shop?authSource=admin`.

## SQLite

SQLite is part of drain. The backup is made while others use the database, with SQLite's own
backup functions, and it is consistent. Do not copy the file instead: what is still in the `-wal` file
would be missing.

## Redis and Valkey

No other programs are needed: drain speaks the protocol itself.

* `rdb` is the snapshot that a replica gets. It needs the right to run `SYNC`, but no access to the server's
  disk. The server forks for it, as it does for `BGSAVE`.
* `resp` is for clouds that do not allow `SYNC`. drain asks for every key, so this is slower,
  and keys may change meanwhile. It is made of `RESTORE` commands. A number in the URL, such as
  `redis://host/3`, takes only this database, which only `resp` can do.
* Both are restored key by key into a running server, which has to have the same or a newer version. An `rdb`
  also works as the `dump.rdb` that the server loads when it starts.
* What a server writes in another order after a restart looks new to `--incremental`.
* A cluster has to be stored node by node.

## Dumps of other programs

`drain restore FILE DATABASE` also takes dumps that drain has not made: of `pg_dump`,
`mysqldump` and `mongodump`, `.rdb` and SQLite files, also compressed with gzip or zstd, or encrypted with
age.
