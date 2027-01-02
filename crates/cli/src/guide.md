# drain: guide for language models

drain makes, checks and restores backups of PostgreSQL, MySQL, MariaDB, MongoDB, SQLite,
Redis and Valkey. One command does one thing and ends. It never asks, and never schedules.

## Rules

1. Add `--json` to every command. Each line of stdout is an object with `event`. The last
   one is the result (`check`, `backup`, `run`, `restore`, `verify`, `prune`, `dump`, `export`, `init`,
   `diff`, `generate`, `update`) or
   `{"event":"error","code":…,"message":…,"hint":…}`.
2. Trust the exit status: 0 done, 1 failed, 2 wrong usage, 3 compared and not
   the same (`diff`, `generate --check`), 23 some places have no backup.
3. Do not put passwords into commands. Use `env:NAME` or `file:PATH` in their place:
   `drain backup env:DATABASE_URL s3://backups/shop`.
4. `restore` refuses to touch a database with data. Only add `--replace` if the user has
   said that this data may be lost.
5. `backup` and `prune` delete old backups only with `--keep`, `--daily`, `--weekly`,
   `--monthly`, `--yearly` or `--keep-for`. Show `drain prune PLACE … --dry-run` first.

## Steps

```sh
drain check env:DATABASE_URL s3://backups/shop --json      # does everything work?
drain backup env:DATABASE_URL s3://backups/shop --json     # full backup
drain list s3://backups/shop --json                        # one object per backup
drain verify s3://backups/shop --json                      # read it, compare checksums
drain restore s3://backups/shop env:NEW_DATABASE_URL --json
drain restore 's3://backups/shop#20261231T030000Z' out/    # the dump itself, as a file
```

## Parts of a backup (PostgreSQL)

```sh
drain backup env:DATABASE_URL s3://backups/shop --format drain --json
drain restore s3://backups/shop env:OTHER_URL --table orders --json          # only this table is read
drain restore s3://backups/shop env:OTHER_URL --table orders --column id --column total --json
drain export s3://backups/shop --out shop.sql --json                         # for psql, without drain
```

- `--format drain` is smaller than the others, and only its parts can be read alone. It does not
  hold owners, granted rights and roles: the warnings `not in the archive: …` say what is left out. Tell the
  user. There is no `--incremental` with it.
- `--replace` with `--table` drops these tables only. Without `--table`, it drops everything.

## Schemas (PostgreSQL)

```sh
drain init env:DATABASE_URL schema.drn --json              # its schema as a short file
drain init env:DATABASE_URL -                              # the same to read it at once
drain diff schema.drn env:DATABASE_URL --json              # `same`, `changes`; exit status 0 or 3
drain generate env:DATABASE_URL --orm drizzle --out schema.ts --json
```

- `--orm` is `drizzle`, `prisma`, `sqlalchemy`, `gorm` or `sqlx`. A schema file or an archive works as well
  as a database. Do not edit what is generated; run it again. With `sqlx`, `*_queries.rs` beside it
  is for the user to edit.
- `limits` lists what the code cannot say, such as views or checks. Tell the user about those that matter.
- None of these changes a database, and drain cannot migrate one yet.

## Choices

- Large database, small changes, every night: `--incremental`. Every backup is complete by
  itself; only new pieces are sent.
- Encryption: `drain keygen backup.key` prints the public key. Use `--encrypt-to age1pq…`
  for backups and `--identity backup.key` to read them. Tell the user to keep the file
  away from the backups: without it they are lost.
- Several options, every time the same: write them into a file, one `name value` per line
  without dashes, and use `--config FILE`.
- Regular backups: a line in the crontab, or a systemd timer.

- `drain update` replaces drain itself. Only run it if the user wants that; `drain update -n`
  tells whether there is a newer version.

## Error codes

`usage`, `not_found`, `permission_denied`, `authentication`, `connection`, `tool_missing`,
`tool_failed`, `incompatible`, `conflict` (data in the way), `busy` (another drain at the
same place), `corrupt`, `syntax` (in a schema file), `disk_full`, `cancelled`, `other`. `hint` says what may help.

All options: `drain --help`. Documentation: https://drain.stegailo.com/llms.txt
