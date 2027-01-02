# Rust library

```sh
cargo add drain-core
```

The package is `drain-core`, the crate you import is `drain`:

```rust
use drain::{Event, Events, Settings};

fn main() -> Result<(), drain::Error> {
    let mut settings = Settings::new("postgres://app@db/shop", "s3://backups/shop")?;
    settings.incremental = true;
    settings.keep.daily = Some(7);
    settings.set("password", "env:BACKUP_PASSWORD")?;
    settings.events = Events::new(|event| {
        if let Event::Warning(message) = event {
            eprintln!("{message}");
        }
    });

    let backup = drain::backup(&settings)?;
    println!("{}: {} bytes stored", backup.run.label(), backup.run.stored);
    Ok(())
}
```

* `Settings::set("compress", "zstd:12")` takes the names of the [options](cli.md), for settings
  that come from a file or a form. `Settings::read` takes a whole
  [file](cli.md#files-with-options). `drain::NAMES` lists all names.
* `backup`, `restore`, `list`, `verify`, `prune`, `check`, `dump`, `dump_to`, `export`, `export_to`, `init`, `diff`, `generate`, `tools` and `get_tools` do what
  the commands of the same names do, once. drain has no schedule: call it when you want a
  backup.
* The library never prints and never asks. Install an `Events` handler to see warnings and
  progress.
* A backup that only some places have is `Ok`: check `Backup::is_partial()`.
* `Error::kind()` tells what sort of error it is, such as `ErrorKind::Conflict`, and
  `Error::hint()` what may help. `ErrorKind::as_str()` gives the
  [names](automation.md#errors) that the command uses.
* `backup.run.id` and `to_json()` are for your own records.

## Async

Every function has a twin, such as `backup_async`:

```rust
let backup = drain::backup_async(&settings).await?;
```

The work is done by threads of its own, so it runs in any runtime, also one with a single thread,
and does not block it. If you drop the future, the work stops and leaves no unfinished
backup.

From elsewhere, `settings.cancel.clone()` gives you a handle whose `cancel()` stops the job.

## Restore

`from` is the place, `to` the database:

```rust
let settings = Settings::new("s3://backups/shop#20261231T030000Z", "postgres://app@new/shop")?;
let restored = drain::restore(&settings)?;
```

Without an ID it is the newest backup. Out of an [archive](cli.md#out-of-an-archive), it can be a part:

```rust
let mut settings = Settings::new("s3://backups/shop", "postgres://app@new/shop")?;
settings.tables.push("orders".into());
settings.columns.extend(["id".into(), "total".into()]);
let restored = drain::restore(&settings)?;     // restored.bytes were read of it

let exported = drain::export(&settings, "orders.sql")?;  // the same as SQL
```

 `list`, `verify` and `prune` look at the place `to`:

```rust
let mut settings = Settings::default();
settings.set("to", "s3://backups/shop")?;
for run in drain::list(&settings)? {
    println!("{} {}", run.id, run.stored);
}
```

## Schemas

[Schemas](schemas.md) of PostgreSQL can be read, compared and written without any file:

```rust
use drain::{Orm, Schema, Settings};

let mut settings = Settings::default();
settings.set("from", "env:DATABASE_URL")?;
let schema: Schema = drain::read_schema(&settings)?;

for table in &schema.tables {
    println!("{}: {} columns", table.name, table.columns.len());
}
let text = schema.to_text();                       // what schema.drn has in it
assert_eq!(Schema::parse(&text)?.fingerprint(), schema.fingerprint());
let sql = schema.to_sql();                         // makes the same in an empty database
let code = schema.to_code(Orm::Drizzle);           // code.text and code.limits
for change in schema.changes(&other) {
    println!("{} {} {}", change.what(), change.kind, change.name);
}
```

`Schema::to_files`, `from_files` and `update_files` are the same for a directory, as a map from paths to texts:
the last one changes only the lines that say something else.

`drain::diff` and `drain::generate` do the same with `from`, `to`, `orm`, `out` and `check` of the
settings, and `drain::derive_steps` writes [the step](schemas.md#steps) for `schema` into the directory `steps`. That two
schemas are not the same is no error: see `Diff::is_same()`, `Generated::changed` and `Derived::is_done()`.

## Migrations

`drain::migrate`, `finish` and `rollback` run [the steps](migrations.md) of `schema` and `steps` in the database `from`, with backups at
the places `to`. `drain::rehearse` tries them with the archive `from` in the test database `to`.

```rust
let mut settings = Settings::default();
settings.set("from", "env:DATABASE_URL")?;
settings.set("to", "s3://backups/shop")?;
settings.set("max-wait", "2s")?;
let done = drain::migrate(&settings)?;
if let Some(step) = &done.waiting {
    println!("{step}: both forms are there, until drain::finish");
}
println!("nobody had to wait longer than {:?}", done.longest);
```

Each has a twin for async code, such as `migrate_async`. If one is interrupted or cancelled, the next call goes on where it was.

## Features

All are on by default. Without them, the program gets smaller:

| feature | |
|---|---|
| `crypto` | encryption |
| `sqlite` | backups of SQLite, with SQLite compiled in |
| `fetch` | downloads or compiles `pg_dump`, `mysqldump` and the like if they are missing |
