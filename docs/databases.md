# Databases

| | URL | formats, the first is the default |
|---|---|---|
| PostgreSQL | `postgres://user@host/db` | `custom`, `directory`, `tar`, `basebackup`, `sql`, [`drain`](#the-format-drain) |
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
* Only `directory` and `drain` are written by several `--jobs` at once.
* `basebackup` copies all files of the server with `pg_basebackup`. The user needs the
  `REPLICATION` right. It is restored into a directory, not into a running server.
* `--globals` adds roles and tablespaces. If the user may not read their passwords, as in most
  clouds, drain says so and leaves them out.
* `drain init`, `diff` and `generate` work with its [schema](schemas.md), and `drain migrate` [changes it](migrations.md) while it is in use.
* `--replace` drops all schemas of the database first. This and the restore are one
  transaction, so if it fails, the old data is still there. With several `--jobs`, it is not.

### The format `drain`

`--format drain` writes one file, `.drain`, with the [schema as text](schemas.md#the-file) and all rows by column. `custom` stays
the default.

```sh
drain backup env:DATABASE_URL s3://backups/shop --format drain
```

What it is good for:

* It is smaller. Three databases, in MB, all with `zstd:3`:

  | | `pg_dump` custom | `drain` |
  |---|---|---|
  | a shop, made up, 398 MB in PostgreSQL | 74.7 | 36.7 |
  | measurements of sensors, made up, 238 MB | 36.9 | 13.7 |
  | the list of packages of Debian, 47 MB | 8.5 | 6.7 |

  Numbers and times gain the most, long texts the least: with `zstd:19`, the last one has 6.0 MB,
  and 6.3 to 6.5 as `custom`. Plain `pg_dump` is faster: 2 seconds for the shop, where drain took 7.
* [Single tables and columns](cli.md#out-of-an-archive) come back without reading the rest.
* Every value comes back bit by bit, and each block has a checksum that is compared before any of it is used.
* [`drain export`](cli.md#out-of-an-archive) makes plain SQL of it, and the [format](format.md) is described byte by byte.

What to know:

* All of it, schema and rows, is from one moment, also with several `--jobs`. The snapshot stays open until the
  last row is read. If the line to the place is slow, `--temp-dir` writes a copy here first, so that it is closed sooner.
* It does **not** have owners, granted rights, default rights, settings of the database, and comments on it. What was left out is
  in the archive, and drain says it when it makes the backup: `not in the archive: …`. Who restores owns everything.
  `--globals` adds the roles, as with other formats. What a [schema](schemas.md#everything-else) does not have, an archive does not have either.
* Large objects are in it. Tables of extensions have only the rows that the extension wants to have in dumps.
* There is no `--incremental` with it, as it is compressed already: after a change, little of it would be the same. `--tool-arg`
  makes no sense here, and there is no `zstd:20` and above.
* It is restored in one transaction, without firing triggers. If that fails, the database is as it was. With several `--jobs`,
  some may stay, as with the other formats.
* It can be restored into the same version of PostgreSQL or a newer one.
* If only some columns are restored, keys, checks and indexes on others stay away.
* With encryption, parts can still be read alone. It takes about half a megabyte more.
* A schema can have functions in it, which run when it is restored. Restore only archives that you trust.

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
