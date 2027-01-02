# Changelog

## 0.3.0

A new format for backups of PostgreSQL, next to the existing ones, which stay as they are.

* `drain backup … --format drain` writes one file with the schema as text and all rows by column.
  In our tests it was 21% to 63% smaller than `pg_dump` with the same compression.
* `drain restore` takes single tables out of it with `--table`, and single columns with `--column`, and
  reads only these, also from S3 and over SSH. `--schema-only` and `--data-only` work too.
* `drain export` makes plain SQL of it, for `psql`.
* The format is open: `docs/format.md` describes every byte.
* These archives go to directories, S3 and over SSH without a copy on this computer.
* What an archive does not have, such as owners and granted rights, is told when it is made.
* `drain init`, `diff` and `generate` read the schema in an archive.
* Fixed: a type and a table with the same name in `schema.drn`, and multirange types, which looked
  different between versions of PostgreSQL.

## 0.2.0

drain can read schemas, for now of PostgreSQL. Nothing of this changes a database.

* `drain init` writes the schema of a database into a short file, `schema.drn`.
* `drain diff` compares two schemas, each a database or a file.
* `drain generate` makes code from a database or a file: for Drizzle, Prisma, SQLAlchemy, GORM
  and sqlx. With `--check`, it only tells whether the code is up to date.
* The same in the Rust crate, which has the schema as types of its own, and in the C library.
* New exit status `3`: two things were compared, and they are not the same.
* New error code `syntax`: a schema file that drain cannot read.

## 0.1.0

The first version: backups of PostgreSQL, MySQL, MariaDB, MongoDB, SQLite, Redis and Valkey,
full and incremental, compressed and encrypted, to directories, over SSH and to S3. As a command, a
Rust crate and a C library.
