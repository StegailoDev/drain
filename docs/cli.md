# Command line

```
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
drain migrate DATABASE PLACE      go the next step: backup, then old and new form side by side
drain finish  DATABASE PLACE      remove the form that is not needed any more
drain rollback DATABASE PLACE     undo the last step, also after finish
drain rehearse ARCHIVE TEST       restore it into a test database, migrate, go back, compare
drain tools                       show which pg_dump, mysqldump, … are there
drain tools   ENGINE[:VERSION]…   get them before they are needed: postgres:16 mysql
drain keygen  [FILE]              make a pair of keys for --encrypt-to
drain update  [X.Y.Z]             install the latest version of drain, or another one
drain guide                       a short guide for language models
```

`DATABASE` is a URL or an SQLite file, see [databases](databases.md). `PLACE` is a directory,
`[user@]host:path`, `dsync://host/path` or `s3://bucket/path`. With several places, the
database is read once and the same backup goes to all of them. If some of them fail, the
others have it, and the exit status is `23`.

`env:NAME` and `file:PATH` stand for a value that is there: for databases, places, passwords
and keys.

The commands about schemas are for PostgreSQL. They have [a page of their own](schemas.md):

| option | default | |
|---|---|---|
| `--replace` | | `init`: bring the files that are there up to date; comments and order stay |
| `--schema PATH` | `schema/` or `schema.drn` | the schema for `derive-steps` |
| `--steps DIR` | `steps/` beside the schema | where its steps are |
| `--from SCHEMA` | what is in Git | `derive-steps`: what the schema was: a revision, a file, a directory, an archive or a database |
| `--name NAME` | after what has changed | `derive-steps`: what the step is called |
| `--check` | | `generate`, `derive-steps`: write nothing, and end with `3` if something is to be done |
| `-n`, `--dry-run` | | `derive-steps`: only print the step |
| `--orm NAME`, `--out FILE` | | `generate`: [what code, and where](schemas.md#code) |

`migrate`, `finish`, `rollback` and `rehearse` run the steps. This is what [migrations](migrations.md) are about:

| option | default | |
|---|---|---|
| `--max-wait TIME` | `5s` | how long others may have to wait for one piece of it, such as `800ms` |
| `--give-up TIME` | `10m` | how long drain looks for a moment in which such a piece fits |
| `--finish` | | `migrate`, `rollback`: do not stop while both forms are there |
| `--set-aside` | | take out rows that do not fit; they are in the backup, and come back with the other form |
| `-n`, `--dry-run` | | only say which steps would run |
| `--schema-only`, `--replace` | | `rehearse`: no rows; a test database that is not empty |
| `--exclude-table NAME` | | `rehearse`: do not compare this one |

## What is stored

| option | default | |
|---|---|---|
| `--full` | yes | all of it, as an ordinary file |
| `--incremental` | | only [the pieces that are new](how-it-works.md#incremental-backups) |
| `--format FORMAT` | the first one | see [databases](databases.md) |
| `--database NAME` | the one in the URL, or all | only this one; may be given several times |
| `--table NAME` | all | only this one; may be given several times |
| `--exclude-table NAME` | | all but this one; may be given several times |
| `--schema-only`, `--data-only` | | tables without rows, or rows without tables |
| `--globals` | | also roles, tablespaces and users |
| `--name NAME` | the database | what the backups are called |

For restores, `--table`, `--schema-only` and `--data-only` choose a part [of an archive](#out-of-an-archive).

An option that the database cannot follow is an error. drain does not ignore any.

If two databases have the same name and go to the same place, give them different
`--name`s: that is how drain knows which backups belong together.

## Compression

| option | default | |
|---|---|---|
| `--compress HOW` | `zstd:3` | `none`, `gzip:1` to `gzip:9`, `zstd:1` to `zstd:22` |
| `--compress-threads N` | 1 | for zstd |
| `--compress-long` | | zstd looks for repetitions in the last 128 MiB; needs that much memory |

Incremental backups are compressed with zstd or not at all, and by one thread. Those of the format
`drain` take `none` or `zstd:1` to `zstd:19`.

## Encryption

| option | |
|---|---|
| `--encrypt-to KEY` | a public key, `age1pq…` or `age1…`; may be given several times, then each key opens it |
| `--password PASSWORD` | encrypts with a password, and reads with it |
| `--identity KEY` | a private key or a file with some, to read; may be given several times |

`drain keygen FILE` writes a private key into the file and prints the public one. These keys
(ML-KEM-768 with X25519) also withstand quantum computers. The public ones are 2000 characters long, so
use `--encrypt-to file:backup.pub`. Short keys of `age-keygen` (X25519) work too, but the format
does not allow both kinds in one file.

## What is kept

| option | |
|---|---|
| `--keep N` | the newest N |
| `--daily N` | the newest one of each of the last N days that have any |
| `--weekly N`, `--monthly N`, `--yearly N` | the same with weeks, months and years |
| `--keep-for TIME` | all that are not older than `30d`, `12w`, `1y` |

A backup stays if any of these wants it. Without them, all stay. The newest one always does.

`drain backup` follows them after it has succeeded, and only for backups with the same name
and of the same kind: `--incremental --keep 14` never removes a full backup. `drain prune`
does the same for all names and both kinds. With `-n` it only shows what it would remove.

Backups that [migrations](migrations.md#the-backups) have made do not count, and stay as long as any other
backup of this name that is older.

Both also remove what backups have left that were [killed](how-it-works.md#after-an-interruption).

Days begin at midnight UTC.

## Out of an archive

A backup that was made with [`--format drain`](databases.md#the-format-drain) can be read in parts, also in S3
or on another computer: only the blocks that are needed are fetched.

```sh
drain restore s3://backups/shop env:OTHER_URL --table orders --table customers
drain restore s3://backups/shop env:OTHER_URL --table orders --column id --column total
drain export  s3://backups/shop --table orders --data-only --out orders.sql
drain export  shop.drain | psql newshop
```

| option | `restore` and `export` |
|---|---|
| `--table NAME` | only this table, with its rows, keys, indexes, and the types and sequences that it needs; may be given several times |
| `--exclude-table NAME` | all but this one; may be given several times |
| `--column NAME` | only this column of the one `--table`; may be given several times |
| `--schema-only` | no rows |
| `--data-only` | only rows, into tables that are there |
| `--replace` | `restore`: with `--table`, only these tables are dropped; with `--data-only`, only their rows. `export`: write over a file |
| `--out FILE` | `export`: by default, the SQL goes to stdout |

Names may have `*` and `?` in them, and a schema before them: `sales.*`. What a part cannot take along, such as a foreign key to a
table that is not in it, is told as a warning.

`drain export` writes SQL for `psql` of any system, with `COPY`. It stops at the first error.
It is no program for other databases.

## Schemas

| option | |
|---|---|
| `--orm NAME` | `generate`: what for, `drizzle`, `prisma`, `sqlalchemy`, `gorm` or `sqlx` |
| `--out FILE` | `generate`: the file, by default stdout |
| `--check` | `generate`: write nothing, and end with `3` if the file is out of date |
| `--replace` | `init`: write over a file; `generate`: over one that drain has not made |

`drain init DATABASE -` writes to stdout.

## How it is done

| option | default | |
|---|---|---|
| `--replace` | | restore over data that is there |
| `--jobs N` | 1 | parallel connections, where the tools can do that |
| `--timeout TIME` | none | give up after `90s`, `10m`, `2h` |
| `--retries N` | 3 | when the connection to the place is lost |
| `--temp-dir DIR` | of the system | full backups need room for the compressed dump there. [Archives](how-it-works.md#archives) do not, unless you give this option |
| `--chunk-size SIZE` | `64K` | average size of the pieces of incremental backups |
| `--pack-size SIZE` | `32M` | size of the files they are stored in |
| `--ssh USER@HOST` | | reach the database through this computer |
| `--container NAME` | | use the programs in this running Docker container |
| `--tools FROM` | `auto` | `system`, `download`, `build` or `docker`, see [how it works](how-it-works.md#where-the-tools-come-from) |
| `--tool-version V` | that of the server | such as `17` |
| `--tool-arg ARG` | | passed on to `pg_dump`, `mysqldump` and so on; may be given several times |

Keep `--chunk-size` as it is once you have backups. After a change, no piece matches the old ones,
and everything is stored again.

## Places

| option | |
|---|---|
| `--s3-endpoint URL` | for storage that is not of AWS |
| `--s3-region NAME`, `--s3-profile NAME` | |
| `--s3-access-key KEY`, `--s3-secret-key KEY`, `--s3-session-token TOKEN` | by default, from the environment and files that the AWS tools use |
| `--place-ssh COMMAND` | instead of `ssh`, such as `ssh -p 2222 -i key` |
| `--place-token TOKEN`, `--place-fingerprint F` | for `dsync://` |
| `--remote-dsync PATH` | where `dsync` is on the other computer |
| `--connections N` | |
| `--bwlimit RATE` | such as `20M` bytes a second |

The other computer needs [dsync](https://dsync.stegailo.com/) 0.6 or later. Archives of the format `drain` are written and read
with its own shell and `dd`. For S3 and directories,
nothing has to be installed.

## Updating

```sh
drain update            # install the latest version
drain update -n         # is there a newer one?
drain update 0.5.0      # exactly this one, which may also be older
```

drain downloads the release and replaces itself only if all of this is right:

1. The list of checksums is signed with the key for releases. Its public part is in the program
   that is installed already, so a changed website or release is not enough to fool it.
2. The list names the version and the kind of computer that were asked for, and the SHA-256 of
   the archive is the one in the list.
3. The new program starts here, and says that it is this version.

The last step is a single change of names. If anything fails before, or if you press Ctrl-C, the
old program stays as it was. Backups that are running go on with the old version. Without a
version, drain never installs an older one.

Where you may not write, such as in `/usr/local/bin`, use `sudo`. There are releases for Linux on
x86-64 and ARM64. Elsewhere, use `cargo install drain-cli --locked`.

drain never looks for updates by itself.

## Files with options

```sh
drain backup --config shop.conf
```

There is one option on each line, without dashes, and its value after a space. `from` is the
database and `to` a place. Switches need no value. Lines that begin with `#` are comments.

```
from         env:DATABASE_URL
to           s3://backups/shop
to           nas:/srv/backups/shop
incremental
compress     zstd:12
keep         14
```

What the command line says goes before the file.

## Output

| option | |
|---|---|
| `--json` | [one JSON object per line](automation.md) on stdout |
| `-P`, `--progress` | show progress also if this is no terminal |
| `-v`, `--verbose` | tell what is done, and with which tools |
| `-q`, `--quiet` | only errors |

## Exit status

| status | meaning |
|---|---|
| `0` | done |
| `1` | failed |
| `2` | the command makes no sense |
| `3` | `diff`: the schemas are not the same; `generate --check`: the file is out of date; `schema derive-steps --check`: a step is missing, or a question is open; `rehearse`: the way back did not bring everything back |
| `23` | the backup is made, but some places do not have it |
| `130` | interrupted; no unfinished backup stays |
