# Scripts and agents

Everything a program needs to run drain and to understand what happened: one JSON object
per line, exit codes, and names for errors that do not change.

```sh
drain backup env:DATABASE_URL s3://backups/shop --json
```

drain never asks questions. `drain guide` prints a short guide for language models, and
this whole documentation is one text file: [llms-full.txt](https://drain.stegailo.com/llms-full.txt).

## Exit status

| status | meaning |
|---|---|
| `0` | done |
| `1` | failed; `code` tells why |
| `2` | the command makes no sense, so trying it again is useless |
| `3` | two schemas are not the same, `generate --check` has found an old file, or `schema derive-steps --check` a missing step or an open question, or the way back in `rehearse` has not brought everything back |
| `23` | the backup is made, but some places do not have it |
| `130` | interrupted |

## JSON

With `--json`, stdout has nothing but JSON, one object per line. Each has an `event`. New
fields and events may be added, so ignore what you do not know.

| `event` | when | fields |
|---|---|---|
| `warning` | something needs attention, but the work goes on | `message` |
| `info` | with `-v`: what is being done | `message` |
| `progress` | with `-P` | `bytes`, `elapsed_s` |
| `check` | the last line of `drain check` | `engine`, `version`, `tls`, `size`, `tool`, `parts`, `places` |
| `backup` | the last line of `drain backup` | `run`, `places`, `elapsed_s` |
| `run` | `drain list`: one for each backup, the newest first | see below |
| `restore` | the last line of `drain restore` | `parts`, `bytes`, `elapsed_s` |
| `verify` | the last line of `drain verify` | `run`, `contents`, `elapsed_s` |
| `prune` | `drain prune`: one for each place | `place`, `runs`, `bytes` |
| `dump` | the last line of `drain dump` | `bytes` |
| `export` | the last line of `drain export`, which needs `--out` then | `file`, `tables`, `rows`, `bytes` (of the SQL), `read` (bytes of the archive), `elapsed_s` |
| `init` | the last line of `drain init` | `file`, `text` (if there is no file), `written`, `removed` (files), `fingerprint`, `tables`, `as_sql`, `left_out` |
| `diff` | the last line of `drain diff` | `same`, `from`, `to`, `changes` |
| `derive-steps` | the last line of `drain schema derive-steps` | `file` (`null` if the schema is what it was), `text`, `from`, `to`, `questions`, `changed` |
| `generate` | the last line of `drain generate` | `orm`, `file`, `text` (if there is no file), `changed`, `queries`, `queries_text`, `limits` |
| `migrate`, `finish`, `rollback` | the last line of these commands | `database`, `steps`, `waiting`, `open`, `archives`, `longest_wait_s`, `elapsed_s` |
| `rehearse` | the last line of `drain rehearse` | `same`, `different`, `archive`, `forward` and `back` (each as in `migrate`), `tables`, `rows`, `elapsed_s` |
| `tool` | `drain tools`: one for each program | `engine`, `program`, `version`, `path`, `own` |
| `update` | the last line of `drain update` | `installed` (the version before), `version` (the latest, or the one you asked for), `updated`, `path` |
| `error` | the last line, if it failed | `code`, `message`, `hint` |

```json
{"event":"run","id":"20261231T063350Z","name":"shop","mode":"incremental","engine":"sqlite","version":"3.55.0","encrypted":false,"size":1519616,"stored":1132,"parts":[{"database":null,"format":"db","ext":"db","size":1519616}],"files":[["runs/shop-20261231T063350Z.idx",1132,"31332bbc…"]]}
```

* `id` is what comes after the `#`: `drain restore s3://backups/shop#20261231T063350Z …`.
* `size` is that of the dump, `stored` what was added to the place for this backup.
* `parts` are the dumps in it, one for each database.
* `places` in `backup` has one object for each place: `error` is `null` or what went wrong,
  and `removed` lists the old backups that are gone now.
* `contents` in `verify` is `false` if there was no key: then the checksums of the files are
  right, but nobody has looked inside.
* `changes` in `diff` has for each thing its `change` (`added`, `removed` or `changed`), `kind`,
  `table`, `name`, and its text `before` and `after`. `from` and `to` have a `fingerprint` each.
* `limits` in `generate` has what the code [cannot say](schemas.md#code): `kind`, `table`, `name` and
  `message`.
* `questions` in `derive-steps` has the [questions](schemas.md#steps) that are open, each after the table and
  column it is about. They are also in the file, where the answers belong.
* `steps` in `migrate` has for each step that was gone its `name`, whether it went `back`, whether it is `finished`, and the columns
  and tables that were `dropped`. `waiting` is the step of which both forms are there, or `null`. `open` is how many
  steps are still to come, and `longest_wait_s` for how long somebody may have had to wait. See [migrations](migrations.md).
* `step` in `run` and `backup` is only there if the backup was made for a migration: the name of the step, where it
  begins and ends, and what the backup is for.
* `bytes` in `restore` is what was read of the backup: for a part of an [archive](cli.md#out-of-an-archive), much
  less than its size.
* `as_sql` in `init` lists what the file has only as SQL, and `left_out` what it does not have at all.

## Errors

```json
{"event":"error","code":"conflict","message":"new.db has tables already","hint":"--replace restores over it"}
```

`message` is for people and may change. `hint` says what may help, or is `null`.

| `code` | meaning |
|---|---|
| `usage` | options that make no sense, or not together |
| `not_found` | a database, backup, file or bucket does not exist |
| `permission_denied` | the user may not do that |
| `authentication` | a wrong password, key or certificate, or none |
| `connection` | the database or the place cannot be reached |
| `tool_missing` | there is no `pg_dump` or the like, and no way to get it |
| `tool_failed` | such a program has failed; the message has its last words |
| `incompatible` | versions that do not go together |
| `conflict` | there is data in the way |
| `busy` | another drain is working at the same place |
| `corrupt` | contents do not match their checksum |
| `syntax` | a schema file that drain cannot read; the message has the file, line and column |
| `disk_full` | no space left |
| `cancelled` | interrupted, or it took longer than `--timeout` |
| `other` | everything else |

`connection` and `busy` are worth another try after a while.

## See first, then do

```sh
drain check env:DATABASE_URL s3://backups/shop --json     # stores nothing
drain prune s3://backups/shop --keep 10 --dry-run --json  # removes nothing
```

`restore` changes a database only if it is empty. `--replace` takes this protection away.

## From Python

```python
import json, subprocess

run = subprocess.run(["drain", "backup", "env:DATABASE_URL", "s3://backups/shop", "--json"],
                     capture_output=True, text=True)
last = json.loads(run.stdout.splitlines()[-1])
if last["event"] == "error":
    raise RuntimeError(f"{last['code']}: {last['message']}")
print(last["run"]["id"], last["run"]["stored"], "bytes stored")
```

Rust and C programs need no second process: see the [crate](rust.md) and the
[C library](c.md).

## Systemd

```ini
# /etc/systemd/system/drain-shop.service
[Service]
Type=oneshot
ExecStart=/usr/local/bin/drain backup --config /etc/drain/shop.conf

# /etc/systemd/system/drain-shop.timer
[Timer]
OnCalendar=*-*-* 03:00
Persistent=true

[Install]
WantedBy=timers.target
```

```sh
systemctl enable --now drain-shop.timer
```
