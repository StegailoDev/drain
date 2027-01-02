# drain

[![crates.io](https://img.shields.io/crates/v/drain-cli.svg)](https://crates.io/crates/drain-cli)
[![docs.rs](https://img.shields.io/docsrs/drain-core)](https://docs.rs/drain-core)

Backups of PostgreSQL, MySQL, MariaDB, MongoDB, SQLite, Redis and Valkey with one
command: to a directory, another computer or S3, whole or only what has changed,
compressed and encrypted.

```sh
drain check   postgres://app@db/shop                      # does everything work?
drain backup  postgres://app@db/shop s3://backups/shop    # a full backup
drain backup  env:DATABASE_URL s3://backups/shop --incremental --daily 7 --weekly 4
drain list    s3://backups/shop
drain restore s3://backups/shop postgres://app@new/shop   # the newest one
drain verify  s3://backups/shop                           # can all of it be read?
drain dump    mysql://root@db/shop shop.sql.zst           # just a dump

drain backup  env:DATABASE_URL s3://backups/shop --format drain   # PostgreSQL, smaller
drain restore s3://backups/shop env:OTHER_URL --table orders      # only this is read
drain export  s3://backups/shop --out shop.sql                    # plain SQL of it

drain init     env:DATABASE_URL                           # the schema, as a short file
drain diff     schema.drn env:DATABASE_URL                # has it changed?
drain schema   derive-steps                               # schema.drn has changed: what about the rows?
drain migrate  env:DATABASE_URL s3://backups/shop         # do it, while your program works
drain rollback env:DATABASE_URL s3://backups/shop         # and back
drain generate env:DATABASE_URL --orm drizzle --out schema.ts
```

* **The right tools by themselves.** drain works with `pg_dump`, `mysqldump`,
  `mongodump` and the like, in the version that fits your server. If they are not
  installed, it downloads the packages of the database's makers, compiles them, or runs
  them in Docker.
* **Ordinary files.** A full backup is a dump as those tools write it. You can restore it
  without drain.
* **Archives of its own**, if you like: `--format drain` stores PostgreSQL [by column](docs/databases.md#the-format-drain). They are
  smaller, and a single table or column comes back out of S3 without the rest. The format is
  [open](docs/format.md).
* **Incremental** for all seven databases: a nightly backup stores only the pieces that are
  new, and yet each backup is complete by itself.
* **Encrypted** with a password or with public keys, also ones that withstand quantum
  computers. The format is that of [age](https://age-encryption.org).
* **Reads schemas** of PostgreSQL: [into short files](docs/schemas.md) that are made for people and for Git,
  compares two of them, asks what a change means for the rows, and makes code for Drizzle, Prisma, SQLAlchemy, GORM and sqlx, straight from a database if you like.
* **Migrates** PostgreSQL [while your program works](docs/migrations.md): a backup first, then the old and the new form of
  the data side by side, and a way back, also after weeks.
* **Does what it is told, once.** There is no daemon and no schedule. Cron or a systemd
  timer starts it, its options say what to store and what to keep, and the place holds
  nothing but files.
* **For scripts and agents**: [JSON, stable error codes, hints](docs/automation.md).
* **Embeddable**, as a [Rust crate](docs/rust.md), for blocking and async code, or as a
  [C library](docs/c.md).
* **One static binary** of about 8 MB, SQLite included.

| | full backup | as SQL | drain has been tried with |
|---|---|---|---|
| PostgreSQL | `custom`, `directory`, `tar`, `basebackup`, `drain` | `sql` | 9.6, 13, 16, 18, 19 |
| MySQL | | `sql` | 5.7, 8.0, 8.4, 9 |
| MariaDB | | `sql` | 10.6, 11.8, 12 |
| MongoDB | `archive`, `bson` | | 4.0, 4.4, 7, 8, 9 |
| SQLite | `db` | `sql` | built in |
| Redis | `rdb` | `resp` | 6, 7, 8 |
| Valkey | `rdb` | `resp` | 8, 9 |

## Install

Linux, x86-64 or ARM64:

```sh
curl -fsSL https://drain.stegailo.com/install.sh | sh
```

Later, `drain update` installs the latest version, if its signature is right.

Windows and macOS, or anywhere else with a Rust toolchain and a C compiler:

```sh
cargo install drain-cli
```

Or with Docker, in the network of the database, [without installing anything](docs/docker.md):

```sh
docker run --rm --network shop_default -v ./backups:/backups \
  ghcr.io/stegailodev/drain backup postgres://app:secret@db/shop /backups
```

There are no binaries for Windows and macOS. The tests run on Linux and Windows; on macOS nobody
has tried drain yet.

## Documentation

* [Getting started](docs/getting-started.md)
* [Your first migration](docs/first-migration.md), for beginners
* [Command line](docs/cli.md)
* [Databases](docs/databases.md)
* [Schemas](docs/schemas.md)
* [Migrations](docs/migrations.md)
* [Docker](docs/docker.md)
* [Scripts and agents](docs/automation.md)
* [Rust library](docs/rust.md)
* [C library](docs/c.md)
* [How it works](docs/how-it-works.md)
* [The archive format](docs/format.md)

The same pages are on the [website](https://drain.stegailo.com/).

drain has been tried with S3 of Railway (Tigris) and with Versity Gateway. Files travel with [dsync](https://dsync.stegailo.com/). drain does not archive the
transaction log, so it restores a database as it was at the time of a backup, not at any
moment between two of them.
