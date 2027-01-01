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
* `backup`, `restore`, `list`, `verify`, `prune`, `check`, `dump`, `dump_to`, `tools` and `get_tools` do what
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

Without an ID it is the newest backup. `list`, `verify` and `prune` look at the place `to`:

```rust
let mut settings = Settings::default();
settings.set("to", "s3://backups/shop")?;
for run in drain::list(&settings)? {
    println!("{} {}", run.id, run.stored);
}
```

## Features

All are on by default. Without them, the program gets smaller:

| feature | |
|---|---|
| `crypto` | encryption |
| `sqlite` | backups of SQLite, with SQLite compiled in |
| `fetch` | downloads or compiles `pg_dump`, `mysqldump` and the like if they are missing |
