# drain-core

The library behind [drain](https://drain.stegailo.com/): backups of PostgreSQL, MySQL,
MariaDB, MongoDB, SQLite, Redis and Valkey to a directory, another computer or S3. The
package is `drain-core`, the crate you import is `drain`.

```rust
let mut settings = drain::Settings::new("postgres://app@db/shop", "s3://backups/shop")?;
settings.incremental = true;
settings.keep.daily = Some(7);
let backup = drain::backup(&settings)?;
println!("{}: {} bytes", backup.run.label(), backup.run.stored);
```

It also reads the schema of a PostgreSQL database, writes it down, compares two of them, and makes
code for Drizzle, Prisma, SQLAlchemy, GORM and sqlx:

```rust
let schema = drain::read_schema(&settings)?;
println!("{}", schema.to_text());
println!("{}", schema.to_code(drain::Orm::Sqlx).text);
```

Every function has an `_async` twin that works in any runtime. See the
[guide](https://drain.stegailo.com/docs/rust/).

## Features

All are on by default.

| feature | |
|---|---|
| `crypto` | encryption |
| `sqlite` | backups of SQLite, with SQLite compiled in |
| `fetch` | downloads or compiles `pg_dump`, `mysqldump` and the like if they are missing |
