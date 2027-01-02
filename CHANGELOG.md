# Changelog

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
