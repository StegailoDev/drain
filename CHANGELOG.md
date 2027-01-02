# Changelog

## 0.5.0

drain changes a PostgreSQL database while programs use it, and brings it back.

* `drain migrate` makes a backup, puts the new form of the data next to the old one, and keeps both in step, so that the old and
  the new release of a program work at the same time. `drain finish` removes the old form.
* `drain rollback` undoes the last step, before or after `drain finish`. What was written since stays if the step says how,
  with `down`. Old values come from the backup.
* `drain rehearse` restores a backup into a test database, goes all steps there and back, and compares every table.
* Nobody waits for one piece of it longer than `--max-wait`. In our tests with a limit of 2 seconds and 200,000 rows under constant load, the
  longest transaction took 0.8 seconds. If a piece takes longer, it is undone and tried again.
* After an interruption, the same command goes on where it was.
* There is no table of drain in the database. Where it stands is seen from its schema.
* Steps have `done:`, a query that says whether `run:` is complete, so that many rows can be changed a part at a time.
* Backups that were made for a migration do not count for `--keep` and its relatives.
* In Rust: `migrate`, `finish`, `rollback`, `rehearse`, and their async twins. In C: commands with the same names.

## 0.4.0

The schema is made to be written by people, and to live in Git. Nothing of this changes a database yet.

* A new version of the format, `drn 2`. `free | pro | team` is a check now, not an enum, and `bigint(> 0)`, `int(0..100)`
  and `str(<= 80)` are checks within the type. Long conditions have a line for each part. Triggers have a line in their table.
  Files of the first version can still be read.
* A schema can be a directory with a file for each table, view and function. Functions are plain `.sql` files. `drain init`,
  `diff` and `generate` take a directory everywhere.
* `drain init --replace` brings files up to date and leaves alone what has not changed, with all comments. It used to write
  the file anew.
* `drain schema derive-steps` compares the schema with the one in Git and writes a step: what becomes of the rows that
  are there. Where only you can know, there is a question in it. With `--check`, it tells CI whether something is missing.
* A schema with an awkward name has a short one in the files: `schema billing = "shop.billing"`.
* In Rust: `Schema::to_files`, `from_files`, `update_files`, and `derive_steps`. In C: `"derive-steps"`.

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
