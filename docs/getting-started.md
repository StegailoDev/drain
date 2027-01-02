# Getting started

## Install

On Linux:

```sh
curl -fsSL https://drain.stegailo.com/install.sh | sh
```

Later, `drain update` replaces it with the [latest version](cli.md#updating), after checking its
signature.

On Windows and macOS, with [Rust](https://rustup.rs) and a C compiler:

```sh
cargo install drain-cli
```

Or use [the Docker image](docker.md).

You need nothing else. If the programs of your database are missing, drain
[gets them](how-it-works.md#where-the-tools-come-from).

## The first backup

See whether drain can reach the database, and what it would do:

```sh
export DATABASE_URL='postgres://app:secret@db.example.com/shop?sslmode=verify-full'
drain check env:DATABASE_URL
```

`env:DATABASE_URL` takes the address from there, so that the password is neither in the
command nor in the history of your shell. `file:/etc/drain/url` works as well. In a URL, write
special characters of a password as `%XX`: `@` is `%40`.

Then make a backup:

```sh
drain backup env:DATABASE_URL s3://backups/shop
```

The place may also be a directory, `user@host:path` over SSH, or `dsync://host/path`. For S3,
the keys come from where the AWS tools look for them, or from
[options](cli.md#places). Other computers need the
[`dsync`](https://dsync.stegailo.com/docs/getting-started/) command.

## Restore it

```sh
drain list    s3://backups/shop
drain restore s3://backups/shop postgres://app@new.example.com/shop
drain restore 's3://backups/shop#20261231T030000Z' postgres://app@new.example.com/shop
```

Without an ID you get the newest backup. A database that has data already is left alone,
unless you add `--replace`.

To get the dump itself, name a directory: `drain restore s3://backups/shop ./out/`.

## Every night

drain does one thing and ends. When it does that is up to cron, a systemd timer or the
Task Scheduler of Windows:

```cron
0 3 * * 1-6  drain backup --config /etc/drain/shop.conf --incremental --keep 14
0 3 * * 0    drain backup --config /etc/drain/shop.conf --full --keep 4
```

`/etc/drain/shop.conf` has the options that both share, without dashes:

```
from        file:/etc/drain/shop.url
to          s3://backups/shop
compress    zstd:9
encrypt-to  file:/etc/drain/backup.pub
```

This makes a full backup on Sundays and an incremental one on the other days. Each line
removes only old backups of its own kind.

## Encrypt it

```sh
drain keygen backup.key > backup.pub
```

`backup.pub` is for the server that makes the backups: with it, one can only encrypt. Keep
`backup.key` somewhere else. Without it, nobody can read the backups, not even you.

```sh
drain backup  env:DATABASE_URL s3://backups/shop --encrypt-to file:backup.pub
drain restore s3://backups/shop env:NEW_DATABASE_URL --identity backup.key
```

A password is simpler: `--password file:/etc/drain/password` for both.

## Try it before you need it

```sh
drain verify s3://backups/shop --identity backup.key
```

This fetches the newest backup, decrypts it and compares every checksum. What it cannot tell
is whether your application is happy with the data, so restore into an empty database from
time to time.

## Change the database

With PostgreSQL, drain also changes the schema while your program runs, and goes back if the change was wrong.
[Your first migration](first-migration.md) shows it from beginning to end.
