# Your first migration

This page is for you if you have never used drain, and never changed a database that is in use. It goes through one
change from beginning to end, with the real commands and what they print. Afterwards, [Migrations](migrations.md) has
all the details.

## What this is about

A program keeps its data in a **database**: tables with columns and rows, like sheets of paper with lines. The
**schema** is the list of tables and columns, without the rows. This is the shop that we look at:

| id | name | email | phone |
|---|---|---|---|
| 1 | Ann | `ann@mail.example` | 555-0101 |
| 2 | Bob | `bob@mail.example` | |
| 3 | Cleo | `cleo@mail.example` | 555-0103 |

One day, a person shall have several addresses instead of one. So `email` has to become `user_emails`, a list. And
nobody calls anybody any more, so `phone` can go. Such a change of the schema, together with the rows that are there
already, is a **migration**.

Three things make it hard:

* **The program is running.** If the column `email` is gone all at once, the program that still asks for it breaks.
* **It takes time.** In a table with a hundred million rows, each of them has to be written anew. Many ways to do that lock
  the table, and the whole shop stands still meanwhile.
* **It may turn out to be wrong.** Then you want to go back, without losing what people have written since.

drain does it like somebody who moves house without a night on the street: first a copy of everything, then the new
home is furnished next to the old one, and both can be used. The old one is only given up when you say so.

<!-- picture: journey -->

## Before you begin

You need three things:

* a PostgreSQL database, and its address. Here, it is in the variable `DATABASE_URL`, such as
  `postgres://app:secret@localhost/shop`
* [drain](getting-started.md#install)
* a directory with [Git](https://git-scm.com), best that of your program. drain compares your schema with the version
  that you have committed last

Try all of it with a test database first. Nothing on this page needs a big one.

## 1. Write the schema down

```sh
drain init env:DATABASE_URL
git add schema.drn
git commit -m "The schema"
```

This only reads the database, and writes what it finds into the file `schema.drn`:

```
drn 2

users
  id: bigint key auto always
  name: str
  email: str
  phone: str?
```

One line for each column: its name, and what it holds. `str` is text. The `?` says that it may be empty.

## 2. Change it

Open the file, and write down what you want to have. Nothing else: not how it came to be so, and not what it was
before.

```diff
 users
   id: bigint key auto always
   name: str
-  email: str
-  phone: str?
+  user_emails: [str]
```

`[str]` is a list of texts. The database does not know of any of this yet.

## 3. Answer what drain cannot know

```sh
drain schema derive-steps
```

```
steps/0001-users.drn is written
3 questions are open:
  users.user_emails: which value do the rows get that are there already? user_emails: up …
  users.email: all of its values go. If that is right: email: drop
  users.phone: all of its values go. If that is right: phone: drop
```

drain sees that two columns are gone and one is new. It cannot see what you mean by that, so it asks. The questions are in the
new file `steps/0001-users.drn`, a **step**. Put the answers in their place:

```
table users
  user_emails: up ARRAY[email]
  email: down user_emails[1]
  email: drop
  phone: drop
```

| line | what it says |
|---|---|
| `user_emails: up ARRAY[email]` | `up` is the way there: the new list has one entry, the old address. This is SQL, the language of the database |
| `email: down user_emails[1]` | `down` is the way back: the old address is the first one of the list. You may leave it out. [What that changes](#with-down-and-without) is below |
| `email: drop`, `phone: drop` | yes, these columns may go. drain never removes anything that you have not allowed like this |

Now commit both, the schema and the step:

```sh
git add schema.drn steps
git commit -m "Several addresses for each user"
```

As long as a question is open, `drain migrate` refuses to begin.

## 4. Rehearse

Nobody should try something like this for the first time where it counts. So let drain try it with a copy. That needs a backup, and an empty test database,
here in `TEST_URL`:

```sh
drain backup   env:DATABASE_URL backups --format drain
drain rehearse backups env:TEST_URL
```

```
shop-20270102T184911Z: 1 step there in 3.72 s, back in 6.48 s, and there again
nobody would have had to wait longer than 0.03 s
compared 3 rows in 1 table: all are what they were
```

`backups` is a directory here. It may as well be [S3 or another computer](cli.md#places). drain has restored the backup into the test database, made the change, undone it, and compared
every row.

## 5. Migrate

```sh
drain migrate env:DATABASE_URL backups
```

```
drain: warning: users: users.user_emails can hold several values, and the old column only one. If an old program changes that one, the others are lost
users: the old and the new form are there
users is half done, and may stay so. When no program uses the form that goes, run drain finish. To go back, run drain rollback
  backup shop-20270102T184922Z
  1.35 s, nobody had to wait longer than 0.03 s
```

This is what has happened:

1. drain has made a **backup**: a copy of everything, in the directory `backups`.
2. It has put the new column next to the old ones, still empty.
3. It has added a **trigger**. That is a small rule inside the database: whenever somebody writes `email`, the
   database writes `user_emails` too, and the other way round.
4. It has filled `user_emails` for the rows that were there already, a few at a time.

Now the table has both forms:

| id | name | email | phone | user_emails |
|---|---|---|---|---|
| 1 | Ann | `ann@mail.example` | 555-0101 | `{ann@mail.example}` |
| 2 | Bob | `bob@mail.example` | | `{bob@mail.example}` |
| 3 | Cleo | `cleo@mail.example` | 555-0103 | `{cleo@mail.example}` |

Nothing has been taken away. Your program has not noticed any of it.

The warning is worth a thought: if Bob has two addresses and the old program changes his `email`, the list has only this one
again. [Migrations](migrations.md#what-programs-see) has a line that keeps the others.

## 6. Release your new program

Take your time: an hour, a day, a month. The old program reads and writes `email`, the new one `user_emails`,
and both may run at once. Say the old one changes Ann's address and adds Dan, and the new one gives Bob
a second address:

| id | name | email | phone | user_emails |
|---|---|---|---|---|
| 1 | Ann | **`ann@new.example`** | 555-0101 | `{ann@new.example}` |
| 2 | Bob | `bob@mail.example` | | **`{bob@mail.example,bob@work.example}`** |
| 3 | Cleo | `cleo@mail.example` | 555-0103 | `{cleo@mail.example}` |
| 4 | **Dan** | **`dan@mail.example`** | **555-0104** | `{dan@mail.example}` |

What a program has written is bold. The trigger has done the other side.

If the new program is no good, `drain rollback` takes the new column away again, and everything is as the old program knows it.

## 7. Finish

When no old program is running any more:

```sh
drain finish env:DATABASE_URL backups
```

```
users: done, without users.email, users.phone
  backup shop-20270102T184924Z
  1.53 s, nobody had to wait longer than 0.03 s
```

The old columns and the trigger are gone. What was in them went into another backup before:

| id | name | user_emails |
|---|---|---|
| 1 | Ann | `{ann@new.example}` |
| 2 | Bob | `{bob@mail.example,bob@work.example}` |
| 3 | Cleo | `{cleo@mail.example}` |
| 4 | Dan | `{dan@mail.example}` |

That was the migration.

## Going back, even now

Days later, somebody finds out that the old form was better after all. Meanwhile, Cleo has got another address, and Eve is new. Neither
of them is in any backup.

```sh
drain rollback env:DATABASE_URL backups     # the old form comes next to the new one
                                            # now release the old program
drain finish   env:DATABASE_URL backups     # the new form goes
```

It is the same as before, only in the other direction. Again, both programs work in between.

### With down, and without

Where do the old values come from? From two places: `down` makes them from what is there now, and the backup knows what was there
before. This is the table after the way back:

<!-- picture: back -->

| name | with `down` | without `down` | why |
|---|---|---|---|
| Ann | `ann@new.example` | `ann@new.example` | nobody has changed this row since, so the backup is right |
| Cleo | **`cleo@new.example`** | `cleo@mail.example` | changed since. `down` knows the new address, the backup only the old one |
| Eve | **`eve@mail.example`** | not in the table | new since. The backup does not know this row, and `email` may not be empty |
| phone | 555-0101, … | 555-0101, … | no program could change it since, so it comes from the backup in both cases |

Without `down`, drain does not simply throw Eve away. It stops, and says so:

```
drain: error: users: not all rows fit: 1 row of users without email
hint: change these rows, or write into the step what they get, with up or down. Or add --set-aside: then they go into the backup, and come back with the other form
```

So if you can say how the old value comes from the new one, write a `down`. It costs one line, and nothing is lost.

## Who waits, and for how long

The whole takes as long as the data needs: seconds for a small table, hours for a very large one. Your program works
meanwhile.

Only a few moments are different. To add a column or a trigger, the database has to **lock** the table: whoever wants to
write has to wait until that is done, like at a door that is closed for a moment. These moments do not get longer with more data.

<!-- picture: flow -->

If somebody else is in the way, such a moment could last. So there is a limit, 5 seconds unless you say something else with `--max-wait`. If it is not
enough, drain undoes the piece, lets everybody through, and tries again a little later.

## If something goes wrong

In none of these cases are rows lost. drain either stops before it changes something, or goes on later where it was. Only one
of them can also stop your program: a full disk. Look at that before you begin.

| what you see | what it means | what to do |
|---|---|---|
| `users has open questions` | a `?` is left in the step | answer it in the file that is named, as in [3](#3-answer-what-drain-cannot-know) |
| `no moment for it was found within 10m` | somebody has used the table without a break all this time, such as a report that runs for hours, or a forgotten `psql` window | wait until that is over, or end it. Then run the same command again |
| the computer went down, or you pressed Ctrl+C | the migration stands in the middle. Your programs go on | run the same command again |
| `no step begins or ends there` | somebody has changed the schema without drain. It says what is different: `column nick of users added` | undo that change, or [take it into your schema](migrations.md#where-the-database-stands) |
| `not all rows fit` | some rows have no place in the other form | change them, or add `--set-aside` |
| `connection to server was lost`, `No space left on device` | the disk of the database is full. PostgreSQL stops then, for your program too | make room, start PostgreSQL if it does not do so itself, and run the same command again |

**Room on the disk.** While both forms are there, a table that gets new values can need twice its space, and the log of the database
grows meanwhile. This tells how large it is now; have at least three times as much free:

```sql
SELECT pg_size_pretty(pg_total_relation_size('users'));
```

If the backup goes to the same disk, it needs room as well.

## The commands once more

| | |
|---|---|
| `drain init` | writes the schema of a database into a file |
| `drain schema derive-steps` | says what has changed in the file, and asks what becomes of the rows |
| `drain rehearse` | tries it there and back with a copy |
| `drain migrate` | makes a backup, and puts the new form next to the old one |
| `drain finish` | takes the old form away |
| `drain rollback` | goes back, before or after that |

`drain help` shows the options of each, and [Migrations](migrations.md) explains all of them.
