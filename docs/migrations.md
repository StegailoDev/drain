# Migrations

If this is new to you, begin with [your first migration](first-migration.md): one example, step by step.

drain changes a PostgreSQL database while your program uses it. It makes a backup, puts the new form of the data next
to the old one, and keeps both in step. The old and the new release of your program work at the same time, and
there is a way back from the first day.

```sh
drain rehearse s3://backups/shop env:TEST_URL           # try it with the newest backup, there and back
drain migrate  env:DATABASE_URL s3://backups/shop       # the new form comes next to the old one
                                                        # now release your new program
drain finish   env:DATABASE_URL s3://backups/shop       # the old form goes
drain rollback env:DATABASE_URL s3://backups/shop       # or back, before or after that
```

What is to be done is in the [steps](schemas.md#steps) that `drain schema derive-steps` writes beside your schema. drain reads
`schema.drn` or `schema/`, and `steps/` beside it, in the directory where you call it; `--schema` and `--steps` say
other ones. A step with an open question does not run.

## What happens

<!-- picture: flow -->

`drain migrate` takes the next step that the database has not gone yet:

1. It makes a backup in the [format `drain`](databases.md#the-format-drain) at the place that you name.
2. It adds the new columns, tables and indexes, and a trigger to each table in which something has two forms.
3. It fills the new columns of old rows, a few at a time. The trigger does the same for what is written meanwhile.
4. It stops and says which step waits for its end. Both forms are there now, and your programs of both versions work.

`drain finish` removes the old columns and tables and the triggers, and gives the new ones their names. Before that,
what goes is stored in another backup.

Then `drain migrate` does the next step. With `--finish`, it does not stop between the two halves, and takes all
steps at once. That is right for a test database, for the first start of a new one, and where no program is running.

If a step only brings something that no old program sees, such as a new table, there is nothing to wait for, and it is done
at once. `-n` only says which steps would run.

### How long it takes

The whole takes as long as the data needs: every row with a new value is written once, and indexes are built. Your
program works meanwhile. It is a little slower, as each write goes through a trigger until the end.

Writes only wait for short pieces of this work. `--max-wait` says for how long at most, by default `5s`. If a piece takes longer, PostgreSQL
undoes it, your program goes on, and drain tries again later. It gives up if it finds no moment
within `--give-up`, by default `10m`; then the next `drain migrate` goes on where this one was. At the end, drain says
how long somebody may have had to wait.

A long transaction of your program, or of somebody who has left `psql` open, keeps drain waiting, but nobody else.

### What programs see

Both versions see a database that looks like their own, with three exceptions:

* A column that changes its type but not its name has the old type until `drain finish`. drain says so. A new program has
  to get along with both for that time, or the column gets a new name.
* If a column with a single value becomes a list, and an old program writes to it, the list has one value again. Say
  how to keep the others: `user_emails: up ARRAY[email] || user_emails[2:]`.
* If a table has a new name, the old name is a view until `drain finish`. Programs can read and write it like a
  table.

## The way back

`drain rollback` undoes the last step.

* **Before `drain finish`**, the old form is still there. The new one goes, and the old one is as your programs left it.
* **After it**, the old form is made again and comes next to the new one, as in `drain migrate`. Then `drain finish`
  ends it. `--finish` does both at once.

Nothing that was written since is lost if the step says how the old value comes from the new one, in `down`:

```
table users
  user_emails: up ARRAY[email]
  email: down user_emails[1]
  email: drop
```

| value | after the way back |
|---|---|
| a row that nobody has changed since | the old value, as it was, from the backup |
| a row that was changed or added, with `down` | what `down` makes of it |
| the same without `down` | the old value from the backup if there is one, or else the default of the column, or nothing |
| a column that only got a new name or a larger type | its value of now; no `down` is needed |
| a dropped column or table | as it was, from the backup |

drain finds the rows by their primary key. A table without one cannot get its values back from a backup, and
drain warns before.

If such a value is not allowed by a rule that only the new form has, as with a new unique index, this rule goes first, and drain says so.

If you go the way there once more, it is the same with the new form: what nobody has touched gets the values that it had there,
and rows that the step has made itself come back with the same keys.

Identity columns and sequences are never set back, so no number comes twice.

### Rows that do not fit

After weeks with the new form, there can be rows that the old one does not allow: an empty value, a word that it did not
know, two rows with the same address. The same can happen on the way there, if old rows break a new rule. Then drain
stops, tells how many there are and in which column, and changes nothing. You can change the rows. Or `--set-aside` takes
them out of the table: they are in the backup, and the next way in the other direction brings them back. If two rows have
the same value where only one may, drain never chooses. That is for you to do.

## SQL of your own

`run:`, `run after:` and `undo:` in a [step](schemas.md#steps) are SQL that drain runs. It can come a second time: after an
interruption, and right before the end, for rows that an old program has written meanwhile. So write it in such a
way that this does no harm, as with `WHERE owner IS NULL`.

Others can go on while it runs, except with the rows that it changes. If somebody has to wait for it longer than `--max-wait`,
it is stopped and undone, and after the third time, drain gives up. For many rows, let it do a part at a time, and say below
`done:` when it is complete. drain repeats it until then:

```
run:
  UPDATE books SET pages = length(body) / 1800
   WHERE id IN (SELECT id FROM books WHERE pages = 0 LIMIT 50000);

done:
  SELECT NOT EXISTS (SELECT 1 FROM books WHERE pages = 0)
```

`undo:` is its way back. Without it, drain writes down each row that `run` changes, and brings these rows back if nobody has changed them
since. This needs a primary key. It makes two small backups for every part, so with very many rows,
write an `undo:`.

A step that only changes rows leaves no trace in the schema. It needs `done:`, because nothing else tells
drain whether it has run. With `undo:`, `done` has to say no again afterwards.

## Where the database stands

drain keeps no table with a history. It compares the schema of the database with those that the steps begin
and end with. So it does not matter how a database came to where it is, and a copy of it stands at the same place.

If it is none of them, somebody has changed it by hand. drain says what is different, and does nothing. Change it back, or [bring your
files up to date](schemas.md#bringing-files-up-to-date) with `drain init … --replace` and derive a step from that.

While both forms are there, a function with the name `drain_migration` holds the step that is running. It goes with
`drain finish`, and so do all columns, triggers and functions whose names begin with `drain_`. Leave them alone until then. An advisory lock keeps
two migrations of the same database apart; the second one ends with the code `busy`.

If drain is interrupted, or the computer goes down, run the same command again. It goes on where it was.

## Rehearsals

```sh
drain rehearse s3://backups/shop env:TEST_URL
```

This restores the newest backup of the format `drain` into a test database, goes all steps that it has not gone yet, goes back step by step,
and compares every table and the schema with what they were. Then it goes forward once more. The exit status is `3` if something is not the
same, and the last line says what. The test database has to be empty, or `--replace` empties it.

If data of production must not be there, `--schema-only` takes the schema and no rows. Then only the steps themselves are tried.

Some tables change whenever something is asked for, such as one in which your own function counts. `--exclude-table NAME` does not compare them.

It says how long each way took, which tells you something about the real one. Nobody works in a test database, though, so locks are
not tried.

## The backups

There is at least one for each step: before it, and one of what `drain finish` removes. The way back needs them, so always name the same place.
`drain list` shows what they are for. They are ordinary backups, and can be restored, exported and verified.

`--keep` and its relatives do not count them, and `drain migrate` never removes any backup. They stay until all other backups of the same name
that are kept are newer. From then on, a way back has no old values, and `down` and the defaults decide.

With `--encrypt-to` or `--password`, they are encrypted. The way back then needs `--identity` or the password.

## Options

| option | default | |
|---|---|---|
| `--max-wait TIME` | `5s` | how long others may have to wait for one piece, such as `800ms` |
| `--give-up TIME` | `10m` | how long drain looks for a moment for such a piece |
| `--finish` | | `migrate`, `rollback`: do not stop while both forms are there |
| `--set-aside` | | take out rows that do not fit |
| `--schema PATH`, `--steps DIR` | `schema/` or `schema.drn`, `steps/` beside it | |
| `-n`, `--dry-run` | | only say which steps would run |
| `--schema-only`, `--replace` | | `rehearse`: no rows; a test database that is not empty |
| `--exclude-table NAME` | | `rehearse`: do not compare this one; may be given several times |

## Rights, and what drain cannot do

The user has to own the tables, and needs `CREATE` in the schema `public`. To write old values without running your triggers, drain
asks for `session_replication_role`. Where it may not have that, as in some clouds, your own triggers run for these rows.

* This works with PostgreSQL. It has been tried with 9.6, 13, 16, 18 and 19. Schemas of other databases come with a later version.
* The type of a domain, and the columns by which a table has partitions, cannot be changed while they are in use. drain says so before it
  begins.
* A table cannot get a new name in the same step in which another table takes the old one: programs of both forms would mean different tables by it.
  Make two steps of it.
* drain does not know how much room the disk of the database has. A table that gets new values can need twice its space for a while, and
  the log of PostgreSQL grows. If the disk is full, PostgreSQL stops, also for your programs. Make room then, and run the same command again.
* Owners and granted rights are not in the steps. A new table belongs to the user who migrates; a column that takes the place of another has its rights.
