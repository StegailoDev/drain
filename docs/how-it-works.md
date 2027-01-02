# How it works

drain runs the database's own program, reads the dump, compresses and encrypts it, and gives the files to
[dsync](https://dsync.stegailo.com/), which brings them to their place.

## Full backups

```
shop-20261231T030000Z.dump.age      the dump
runs/shop-20261231T030000Z.json     what it is: database, version, checksum
```

The dump is an ordinary file: `.dump` for `pg_restore`, `.sql.zst` for `zstd -d` and
`psql` or `mysql`, `.age` for `age -d`. The description is written last. Without it, there is
no backup, so one that was interrupted is never taken for a good one.

The whole file is first written to `--temp-dir` and then sent. drain looks at the size of the
last backup to see whether there is room.

## Archives

Backups of the [format `drain`](databases.md#the-format-drain) are made by drain itself. It asks PostgreSQL for the rows through `psql`, in binary
form, and writes them by column, in groups of up to 32 MB. Each block is read again and compared with the
rows before it is stored.

```
shop-20261231T030000Z.drain         the schema as text, blocks of values, and an index at the end
```

It is not written to `--temp-dir` first: it goes straight to directories, to S3 in parts, and over SSH. So a backup can be larger
than the disk of this computer. With `dsync://` places, or if you give `--temp-dir`, there is a copy in between.

To read a part, drain fetches the end of the file with the index, and then the blocks of the tables and columns that it
needs. Out of an archive of 64 MB, a small table took 0.1 MB from S3, and 0.2 MB over SSH. `drain verify` reads
the whole file, as the checksum of a file is that of all of it.

Memory does not depend on the size of tables, but on the number of `--jobs` and `--compress-threads`. Of a database with 3.1 GB, the
backup took 290 MB, and 680 MB with four of each; the restore took 100 MB. A single value is always in memory as a whole.

[The format](format.md) is described byte by byte.

## After an interruption

If a backup fails, or is stopped with Ctrl-C or `--timeout`, drain removes everything that it has
stored of it.

It cannot do that after `kill -9`, a power failure, or if the connection is gone for good. Then
complete files stay, but also parts of those that were on their way: hidden files like
`.NAME.dsync-part` in directories, and unfinished uploads in S3, which cost money but are in
no listing. They do no harm to other backups. Later backups with `--keep` or another
[rule](cli.md#what-is-kept) remove them, and so does `drain prune`: the parts after a day, and the
complete files after a week. Unfinished files of other programs are left alone.

Without such rules, drain removes nothing by itself. Then `dsync clean PLACE` helps, or in S3
a lifecycle rule for the bucket, `AbortIncompleteMultipartUpload` after a few days.

## Incremental backups

The database is always read as a whole. What gets smaller is what has to be sent and stored.

drain cuts the dump into pieces of about 64 KB. Where to cut depends on the contents, so a
new row in the middle changes one or two pieces, not all after it. Pieces that the
place already has are not stored again. New ones are collected into packs:

```
packs/shop-20261231T030000Z/00001   new pieces, compressed, 32 MB
runs/shop-20261231T030000Z.idx      which pieces make the dump
runs/shop-20261231T030000Z.json     what it is, written last
```

* Each backup is complete by itself. There is no chain that has to be applied in order, and any
  of them can be removed.
* Files never change after they were written.
* Many backups share the same packs. If one gets damaged, all of them suffer. That is what a
  `--full` backup now and then is for: it depends on nothing else.
* If less than half of a pack is still in use, the next backup stores its rest again,
  and the old one goes.
* The packs are sent while the dump runs, so little room is needed on this computer.

How much this saves depends on where the changes are. A PostgreSQL table with 2 million
rows, whose full backup is 111 MB:

| since the last backup | stored |
|---|---|
| nothing | 0.2 MB |
| 1% new rows | 1.0 MB |
| 1% of the rows changed, the latest ones | 2.1 MB |
| 0.01% of the rows changed, all over the table | 10.7 MB |
| 1% of the rows changed, all over the table | 111 MB |

So it pays for tables that mostly grow, such as orders, messages and logs. If single rows
change everywhere, each of them makes a whole piece new, and full backups are as good. A
smaller `--chunk-size` helps a little. `drain list` shows what each backup has added.

The list of known pieces is kept in a cache on this computer. You can delete it: drain
then reads it from the place. With `--encrypt-to` it cannot, since the server that makes
backups has no key to read any. The next backup then stores everything once more.

## The place is only storage

Options decide what is stored, how, and what is kept. drain looks at the place only to
see which files are there: to not send pieces twice, and to remove what the options say. No
setting is ever read from it.

Nothing on your computer is needed either. Backups can be listed and restored from any other one that
has the address and the key.

Two backups to the same place at the same time would remove each other's files, so the second one ends at once with
the error `busy`. This works on one computer only. If several computers store backups, give each
its own directory.

## Where the tools come from

`--tools auto` tries these in order, until one fits the version of the server:

1. **`system`**: what is installed.
2. **`download`**: packages of the makers (PostgreSQL's apt repository, MySQL, MariaDB,
   MongoDB), unpacked into drain's cache. Checksums are compared. Nothing is
   installed, and no root is needed. On Linux only, and not for MySQL on ARM64, which has
   no such packages.
3. **`build`**: PostgreSQL and MariaDB, compiled from source. This needs `gcc` or `clang` and
   `make`, for MariaDB also `cmake`. On Linux and macOS.
4. **`docker`**: the official image, run once.

`drain tools` lists what is there. `drain check` tells which one a backup would use. SQLite, Redis and
Valkey need none.

`drain tools postgres:16 mysql` gets them in advance, for computers that later have no internet. The
[Docker image](docker.md) has all of them.

They are kept in `~/.cache/drain`, on Windows in `%LOCALAPPDATA%\drain`, or in
`DRAIN_CACHE`. You can delete it.

## Passwords

Passwords never go into the arguments of other programs, where everyone on the computer could see
them. They are passed on in the environment or in files that only you can read.

Backups are encrypted by the [age](https://docs.rs/age) crate. Names of files, sizes, times and the
descriptions in `runs/` are not encrypted: who can read the place sees that there is a PostgreSQL
database called shop, but nothing that is in it.

With incremental backups and a password, the sizes of the pieces could in theory tell something about known
data that is stored among others. If that matters, use full backups.

## Limits

* No moments between backups: drain does not archive WAL or binlogs.
* No snapshots of whole Redis clusters or sharded MongoDB clusters.
* It has been tried on Linux and Windows, but not on macOS.
