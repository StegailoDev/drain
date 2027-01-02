//! What `drain`, `drain --help` and `drain guide` print.

pub const SHORT: &str = "\
drain: database backups with one command

  drain check   DATABASE            connect, and tell what a backup would do
  drain backup  DATABASE PLACE…     make a backup
  drain list    PLACE               show the backups there
  drain restore PLACE[#ID] DATABASE restore the newest one, or another
  drain verify  PLACE[#ID]          read it and compare all checksums
  drain export  ARCHIVE             plain SQL of a backup in the format drain

  drain init    DATABASE            write its schema into schema.drn
  drain diff    A B                 compare two schemas
  drain schema derive-steps         write down what a change of schema.drn does to the rows
  drain migrate DATABASE PLACE      go the next step while programs work; finish ends it
  drain rollback DATABASE PLACE     and back
  drain generate DATABASE --orm X   code for drizzle, prisma, sqlalchemy, gorm, sqlx

DATABASE is postgres://, mysql://, mariadb://, mongodb://, redis://, valkey:// or an
SQLite file. PLACE is a directory, HOST:PATH, dsync://HOST/PATH or s3://BUCKET/PATH.

  drain backup postgres://app@db/shop s3://backups/shop
  drain backup env:DATABASE_URL s3://backups/shop --incremental --daily 7
  drain restore s3://backups/shop postgres://app@new/shop

drain --help lists all commands and options.
";

pub const LONG: &str = "\
drain: database backups with one command

Usage:
  drain check   DATABASE [PLACE…]   connect, and tell what a backup would do
  drain backup  DATABASE PLACE…     make a backup, then remove old ones if told to
  drain list    PLACE               show the backups there, the newest first
  drain restore PLACE[#ID] TARGET   restore the newest backup, or another one
  drain restore FILE TARGET         restore a dump, also one of another program
  drain verify  PLACE[#ID]          read a backup and compare all checksums
  drain prune   PLACE… --keep N     remove old backups
  drain dump    DATABASE [FILE]     write one dump, as in shop.sql.zst, or to stdout
  drain export  ARCHIVE [--out FILE]  write plain SQL of a backup in the format drain
  drain init    DATABASE [FILE|DIR] write its schema into a file, schema.drn by default, or
                                    into a directory with a file for each table
  drain diff    A B                 compare two schemas: databases, files, or archives
  drain schema derive-steps         write the step from the schema in Git to the one that is
                                    there now: what becomes of the rows
  drain generate SOURCE --orm NAME  make code from the schema of a database or file
  drain migrate DATABASE PLACE      go the next step: a backup, then the old and the new form
                                    side by side, while programs work
  drain finish  DATABASE PLACE      remove the form that is not needed any more
  drain rollback DATABASE PLACE     undo the last step, also after finish
  drain rehearse ARCHIVE TARGET     restore it into a test database, migrate, go back, and
                                    compare
  drain tools                       show which pg_dump, mysqldump, … are there
  drain tools   ENGINE[:VERSION]…   get them before they are needed: postgres:16 mysql
  drain keygen  [FILE]              make a pair of keys for --encrypt-to
  drain update  [X.Y.Z]             install the latest version of drain, or another one
  drain guide                       a short guide for language models

DATABASE:
  postgres://USER@HOST/DB?sslmode=verify-full     all that libpq knows
  mysql://USER@HOST/DB   mariadb://USER@HOST/DB
  mongodb://USER@HOST/DB   mongodb+srv://…
  redis://HOST   rediss://HOST   valkey://HOST
  app.db   sqlite:///srv/app.db
  Without DB, all databases of the server are taken.
ARCHIVE:
  a file, or PLACE[#ID], of the format drain
PLACE:
  a directory, [USER@]HOST:PATH over SSH, dsync://HOST/PATH, s3://BUCKET/PATH
TARGET:
  a DATABASE, or a file or directory for the dumps themselves

env:NAME and file:PATH stand for a value that is there, so that no password has to be
in the command: drain backup env:DATABASE_URL s3://backups/shop

What is stored:
      --full               all of it, as an ordinary file (default)
      --incremental        only what the last backup did not have
      --format FORMAT      postgres: custom, directory, tar, basebackup, sql, drain
                           mongodb: archive, bson    sqlite: db, sql
                           redis, valkey: rdb, resp  mysql, mariadb: sql
      --database NAME      only this one (*)
      --table NAME         only this one (*)
      --exclude-table NAME all but this one (*)
      --schema-only        no data
      --data-only          no schema
                           with the format drain, these work for restore and export too
      --column NAME        restore, export: only this one of the --table, out of the
                           format drain (*)
      --globals            also roles and tablespaces
      --name NAME          what the backups are called (default: the database)

Compression and encryption:
      --compress HOW       none, gzip:1-9, zstd:1-22 (default zstd:3)
                           format drain: none, zstd:1-19
      --compress-threads N
      --compress-long      look for repetitions in 128 MiB
      --encrypt-to KEY     public key, age1pq… or age1… (*)
      --password PASSWORD  encrypt with a password, and read with it
      --identity KEY|FILE  private key to read with (*)

What is kept (without these, everything is):
      --keep N             the newest N; the newest one always stays
      --daily N            one a day of the last N days that have any
      --weekly N  --monthly N  --yearly N
      --keep-for TIME      all that are not older than 30d, 12w, 1y
  -n, --dry-run            prune: only show what would be removed
                           derive-steps: only print the step
                           migrate, finish, rollback: only tell what would be done
                           update: only tell whether there is a newer version

Schemas (PostgreSQL only):
      --orm NAME           drizzle, prisma, sqlalchemy, gorm, sqlx
      --out FILE           where the code goes (default: stdout), also the SQL of export
      --schema PATH        derive-steps: the schema (default: schema/ or schema.drn)
      --steps DIR          derive-steps: where the steps are (default: steps/ beside it)
      --from SCHEMA        derive-steps: what it was, if Git does not know: a revision, a
                           file, an archive or a database
      --name NAME          derive-steps: what the step is called
      --check              generate, derive-steps: write nothing; exit status 3 if a file is
                           out of date or a question is open

Migrations (PostgreSQL only), with --schema and --steps as above:
      --max-wait TIME      how long others may have to wait for one piece, such as 800ms
                           (default 5s)
      --give-up TIME       how long to look for a moment for such a piece (default 10m)
      --finish             migrate, rollback: do not stop while both forms are there
      --set-aside          take out rows that do not fit; the backup has them
      --schema-only        rehearse: no rows
      --exclude-table NAME rehearse: do not compare this one (*)

How it is done:
      --replace            restore over data that is there; generate, export: over a file;
                           init: bring the files up to date, comments stay;
                           rehearse: empty the test database
      --jobs N             parallel connections, where the tools can do that
      --timeout TIME       give up after 90s, 10m, 2h
      --retries N          for lost connections to the place (default 3)
      --temp-dir DIR
      --chunk-size SIZE    pieces of incremental backups (default 64K)
      --pack-size SIZE     files they are stored in (default 32M)
      --ssh USER@HOST      reach the database through this computer
      --container NAME     use the programs in this running Docker container
      --tools FROM         auto, system, download, build, docker
      --tool-version V     such as 17
      --tool-arg ARG       pass it on to pg_dump, mysqldump, … (*)

Places:
      --s3-endpoint URL  --s3-region NAME  --s3-profile NAME
      --s3-access-key KEY  --s3-secret-key KEY  --s3-session-token TOKEN
      --place-ssh COMMAND  --place-token TOKEN  --place-fingerprint F
      --remote-dsync PATH  --connections N
      --bwlimit RATE       leave something of the line for others: 20M a second

Other:
      --config FILE        read options from a file: NAME VALUE on each line
      --json               one JSON object per line on stdout
  -P, --progress           show progress also if this is no terminal
  -v, --verbose            tell what is done
  -q, --quiet              only errors
  -h, --help  -V, --version

(*) may be given several times.

Exit status: 0 done, 1 failed, 2 wrong usage, 3 compared and not the same,
23 some places have no backup, 130 interrupted. drain never schedules anything: use cron or a systemd timer.

  0 3 * * *  drain backup env:DATABASE_URL s3://backups/shop --daily 7 --weekly 4

Migrations, step by step: https://drain.stegailo.com/docs/first-migration/
";

pub const GUIDE: &str = include_str!("guide.md");
