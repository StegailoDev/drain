# Changelog

## 0.5.0

drain knows the schema of a PostgreSQL database, changes it while programs use it, and brings it back. Backups have a new
format, next to the existing ones, which stay as they are.

If you have never done this: [your first migration](https://drain.stegailo.com/docs/first-migration/) goes through one example, step by step.

**Migrations**

* `drain migrate` makes a backup, puts the new form of the data next to the old one, and keeps both in step, so that the old and
  the new release of a program work at the same time. `drain finish` removes the old form.
* `drain rollback` undoes the last step, before or after `drain finish`. What was written since stays if the step says how,
  with `down`. Old values come from the backup.
* `drain rehearse` restores a backup into a test database, goes all steps there and back, and compares every table.
* Nobody waits for one piece of it longer than `--max-wait`. In our tests with a limit of 2 seconds and 200,000 rows under constant load, the
  longest transaction took just under a second. If a piece takes longer, it is undone and tried again.
* After an interruption, the same command goes on where it was.
* There is no table of drain in the database. Where it stands is seen from its schema.
* Nothing is dropped unless the step says `drop`.

**Schemas**

* `drain init` writes the schema of a database into a short file, `schema.drn`, or into a directory with a file for each table,
  view and function. With `--replace`, it changes only the lines that say something else, and keeps your comments.
* `drain diff` compares two schemas, each a database, a file, a directory or an archive.
* `drain schema derive-steps` compares the schema with the one in Git and writes a step: what becomes of the rows that
  are there. Where only you can know, there is a question in it. With `--check`, it tells CI whether something is missing.
* `drain generate` makes code from a database or a file: for Drizzle, Prisma, SQLAlchemy, GORM and sqlx.

**Archives**

* `drain backup … --format drain` writes one file with the schema as text and all rows by column.
  In our tests it was 21% to 63% smaller than `pg_dump` with the same compression.
* `drain restore` takes single tables out of it with `--table`, and single columns with `--column`, and
  reads only these, also from S3 and over SSH. `--schema-only` and `--data-only` work too.
* `drain export` makes plain SQL of it, for `psql`.
* These archives go to directories, S3 and over SSH without a copy on this computer.
* The format is open: `docs/format.md` describes every byte.

**Fixed**

* A backup with a password could be called damaged on a computer that is slow or has much to do. It was not, and opens now.
* Several drains that read a new place at the same moment got in each other's way.

**For programs**

* All of this is in the Rust crate, with async twins, and in the C library.
* New exit status `3`: two things were compared, and they are not the same.
* New error code `syntax`: a schema file that drain cannot read.
* Backups that were made for a migration do not count for `--keep` and its relatives.

## 0.1.0

The first version: backups of PostgreSQL, MySQL, MariaDB, MongoDB, SQLite, Redis and Valkey,
full and incremental, compressed and encrypted, to directories, over SSH and to S3. As a command, a
Rust crate and a C library.
