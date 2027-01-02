# drain: guide for language models

drain makes, checks and restores backups of PostgreSQL, MySQL, MariaDB, MongoDB, SQLite,
Redis and Valkey. One command does one thing and ends. It never asks, and never schedules.

## Rules

1. Add `--json` to every command. Each line of stdout is an object with `event`. The last
   one is the result (`check`, `backup`, `run`, `restore`, `verify`, `prune`, `dump`, `export`, `init`,
   `diff`, `derive-steps`, `generate`, `migrate`, `finish`, `rollback`, `rehearse`, `update`) or
   `{"event":"error","code":…,"message":…,"hint":…}`.
2. Trust the exit status: 0 done, 1 failed, 2 wrong usage, 3 compared and not
   the same (`diff`, `rehearse`, and `generate` and `schema derive-steps` with `--check`), 23 some places have no backup.
3. Do not put passwords into commands. Use `env:NAME` or `file:PATH` in their place:
   `drain backup env:DATABASE_URL s3://backups/shop`.
4. `restore` refuses to touch a database with data. Only add `--replace` if the user has
   said that this data may be lost.
5. `backup` and `prune` delete old backups only with `--keep`, `--daily`, `--weekly`,
   `--monthly`, `--yearly` or `--keep-for`. Show `drain prune PLACE … --dry-run` first.
6. `migrate`, `finish` and `rollback` change the database. Only run them if the user wants that for this database. Never run
   `finish` by yourself: it removes what the old release of the program needs.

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
drain init env:DATABASE_URL schema --json                  # or a directory, one file for each table
drain init env:DATABASE_URL -                              # the same to read it at once
drain diff schema.drn env:DATABASE_URL --json              # `same`, `changes`; exit status 0 or 3
drain schema derive-steps --json                           # after schema.drn has changed
drain generate env:DATABASE_URL --orm drizzle --out schema.ts --json
```

- To change the schema, edit `schema.drn` (or the files in `schema/`): it says only what the schema is now.
  Then run `drain schema derive-steps`. It compares with Git and writes `steps/NNNN-name.drn`, where
  `questions` are lines such as `owner: ? which value do …`. Put an answer in place of the whole question:
  `owner: up 0` (SQL over the old row), `name: from title` (renamed), `title: drop` (its values are lost),
  `note: none` (there are no such rows). Ask the user before any `drop`. Run it again until `questions` is empty.
- Commit the schema and its step together. `drain schema derive-steps --check` in CI ends with 3 if one is missing.
- `--orm` is `drizzle`, `prisma`, `sqlalchemy`, `gorm` or `sqlx`. A schema file or an archive works as well
  as a database. Do not edit what is generated; run it again. With `sqlx`, `*_queries.rs` beside it
  is for the user to edit.
- `limits` lists what the code cannot say, such as views or checks. Tell the user about those that matter.
- None of these changes a database.

## Migrations (PostgreSQL)

```sh
drain rehearse s3://backups/shop env:TEST_URL --json       # newest archive: there, back, compared
drain migrate env:DATABASE_URL s3://backups/shop -n --json # which steps would run
drain migrate env:DATABASE_URL s3://backups/shop --json    # backup, then old and new form side by side
drain finish env:DATABASE_URL s3://backups/shop --json     # the old form goes
drain rollback env:DATABASE_URL s3://backups/shop --json   # or back, before or after finish
```

- They need the schema and `steps/` of the project, and always the same place: the way back reads the backups there.
- `migrate` stops when `waiting` names a step: now the new release of the program goes out, then `finish`. With
  `--finish` it goes all steps without a stop, which is right for test databases only.
- Writes wait at most `--max-wait` (default 5s) for one piece. The whole takes as long as the data needs. After an interruption
  or `busy`, run the same command again.
- `conflict` with rows that do not fit: tell the user how many there are. `--set-aside` takes them out of the table, so ask first.
- `conflict` with a database that fits no step: somebody changed it by hand. Show the difference, do not repair it by yourself.
- New values that the old column cannot know need `down`, such as `email: down user_emails[1]`. SQL below `run:` may run twice; for many
  rows, use `LIMIT` and a query below `done:`.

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
