//! drain: backups of PostgreSQL, MySQL, MariaDB, MongoDB, SQLite, Redis and Valkey
//! to a directory, another computer or S3.
//!
//! This is the library behind the `drain` command. It does what it is told once, and
//! returns: when a backup is made is up to whoever calls it.
//!
//! ```no_run
//! use drain::Settings;
//!
//! let mut settings = Settings::new("postgres://app@db/shop", "s3://backups/shop")?;
//! settings.incremental = true;
//! settings.keep.daily = Some(7);
//! settings.set("password", "env:BACKUP_PASSWORD")?;
//! let backup = drain::backup(&settings)?;
//! println!("{}: {} bytes", backup.run.label(), backup.run.stored);
//! # Ok::<(), drain::Error>(())
//! ```
//!
//! The functions have `_async` twins that work in any runtime: the work is done by
//! threads of its own. Dropping its future stops the work.

mod archive;
mod catalog;
mod chunk;
mod code;
mod codec;
mod engine;
mod error;
mod event;
mod incremental;
mod index;
mod jobs;
mod json;
mod migrate;
mod net;
mod place;
mod prune;
mod remote;
pub mod schema;
mod seal;
mod settings;
mod source;
mod sys;
mod tools;
mod tunnel;

pub use catalog::{Part, Run, StoredFile};
pub use code::jobs::Generated;
pub use code::{Code, Limit, Orm};
pub use dsync;
pub use error::{Error, ErrorKind, Result};
pub use event::{Cancel, Event, Events};
pub use jobs::{Backup, Check, Exported, Pruned, Restored, Stored, Verified};
pub use migrate::work::{Gone, Migrated, Rehearsed};
pub use schema::derive::Derived;
pub use schema::jobs::{Diff, Init};
pub use schema::{Change, Schema};
pub use seal::KeyPair;
#[cfg(feature = "crypto")]
pub use seal::keygen;
pub use settings::{Compress, Keep, NAMES, Secret, Settings, Tools, ValueKind};
pub use tools::Tool;

use event::Ctx;
use std::path::Path;

fn run<T: Send + 'static>(
    settings: &Settings,
    work: impl FnOnce(&Settings, &Ctx) -> Result<T> + Send + 'static,
) -> Result<T> {
    let settings = settings.clone();
    sys::join(sys::thread("drain", move || {
        perform(&settings, Cancel::new(), work)
    })?)
}

fn perform<T>(
    settings: &Settings,
    dropped: Cancel,
    work: impl FnOnce(&Settings, &Ctx) -> Result<T>,
) -> Result<T> {
    let mut ctx = Ctx::new(
        settings.events.clone(),
        settings.cancel.clone(),
        settings.timeout,
    );
    ctx.dropped = dropped;
    // Whatever has failed because the job was stopped, that is why.
    work(settings, &ctx).map_err(|e| ctx.check().err().unwrap_or(e))
}

async fn run_async<T: Send + 'static>(
    settings: &Settings,
    work: impl FnOnce(&Settings, &Ctx) -> Result<T> + Send + 'static,
) -> Result<T> {
    struct Guard(Cancel);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }
    let settings = settings.clone();
    let guard = Guard(Cancel::new());
    let dropped = guard.0.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    sys::thread("drain", move || {
        let _ = tx.send(perform(&settings, dropped, work));
    })?;
    match rx.await {
        Ok(result) => result,
        Err(_) => Err(error::err!(Other, "internal error")),
    }
}

/// Makes a backup of the database `from` at each of the places `to`, and then removes
/// old ones there if [`Settings::keep`] has rules.
///
/// It is an error if no place has the backup. If only some have it, see
/// [`Backup::is_partial`].
pub fn backup(settings: &Settings) -> Result<Backup> {
    run(settings, jobs::backup)
}

/// Like [`backup`], for async code.
pub async fn backup_async(settings: &Settings) -> Result<Backup> {
    run_async(settings, jobs::backup).await
}

/// Restores a backup into the database `to`, or as files into a directory.
///
/// `from` is a place, which means its newest backup, or a place and the ID or name of
/// one: `s3://backups/shop#20261231T030000Z`. It may also be a dump in a local file.
///
/// A database with data in it is an error, unless [`Settings::replace`] is set.
pub fn restore(settings: &Settings) -> Result<Restored> {
    run(settings, jobs::restore)
}

/// Like [`restore`], for async code.
pub async fn restore_async(settings: &Settings) -> Result<Restored> {
    run_async(settings, jobs::restore).await
}

/// The backups at the place `to`, the newest first.
pub fn list(settings: &Settings) -> Result<Vec<Run>> {
    run(settings, jobs::list)
}

/// Like [`list`], for async code.
pub async fn list_async(settings: &Settings) -> Result<Vec<Run>> {
    run_async(settings, jobs::list).await
}

/// Fetches a backup from the place `to`, and compares all checksums.
pub fn verify(settings: &Settings) -> Result<Verified> {
    run(settings, jobs::verify)
}

/// Like [`verify`], for async code.
pub async fn verify_async(settings: &Settings) -> Result<Verified> {
    run_async(settings, jobs::verify).await
}

/// Removes the backups at the places `to` that [`Settings::keep`] does not want. With
/// [`Settings::dry_run`], it only tells which.
pub fn prune(settings: &Settings) -> Result<Vec<Pruned>> {
    run(settings, jobs::prune)
}

/// Like [`prune`], for async code.
pub async fn prune_async(settings: &Settings) -> Result<Vec<Pruned>> {
    run_async(settings, jobs::prune).await
}

/// Connects to the database `from`, and to the places `to` if there are any, but
/// stores nothing.
pub fn check(settings: &Settings) -> Result<Check> {
    run(settings, jobs::check)
}

/// Like [`check`], for async code.
pub async fn check_async(settings: &Settings) -> Result<Check> {
    run_async(settings, jobs::check).await
}

/// The programs on this computer with which drain can make dumps. Others are
/// downloaded, built or taken from Docker images when they are needed.
pub fn tools(settings: &Settings) -> Result<Vec<Tool>> {
    run(settings, |_, ctx| tools::all(ctx))
}

/// Like [`tools`], for async code.
pub async fn tools_async(settings: &Settings) -> Result<Vec<Tool>> {
    run_async(settings, |_, ctx| tools::all(ctx)).await
}

/// Downloads such programs before they are needed, for computers that later have no way
/// to do that. `names` are databases with or without a version, as in `postgres:16`. With
/// [`Tools::Build`], they are compiled.
pub fn get_tools(settings: &Settings, names: &[&str]) -> Result<Vec<Tool>> {
    let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
    run(settings, move |s, ctx| {
        names.iter().map(|name| tools::get(name, s, ctx)).collect()
    })
}

/// Writes a dump of the database `from` into a file. Its ending chooses format and
/// compression, as in `shop.sql.zst`, unless the settings do. Returns the size of the
/// dump before compression.
pub fn dump(settings: &Settings, path: impl AsRef<Path>) -> Result<u64> {
    let path = path.as_ref().to_path_buf();
    run(settings, move |s, ctx| jobs::dump_file(s, &path, ctx))
}

/// Like [`dump`], for async code.
pub async fn dump_async(settings: &Settings, path: impl AsRef<Path>) -> Result<u64> {
    let path = path.as_ref().to_path_buf();
    run_async(settings, move |s, ctx| jobs::dump_file(s, &path, ctx)).await
}

/// Like [`dump`], but writes to anything.
pub fn dump_to(settings: &Settings, mut out: impl std::io::Write + Send + 'static) -> Result<u64> {
    run(settings, move |s, ctx| jobs::dump(s, &mut out, ctx))
}

/// Writes an archive of the format `drain` as SQL, which `psql` restores without drain.
///
/// `from` is a file, or a place with a backup, as for [`restore`]. [`Settings::tables`],
/// [`Settings::columns`], [`Settings::schema_only`] and [`Settings::data_only`] choose a
/// part, and then only that is read.
pub fn export(settings: &Settings, path: impl AsRef<Path>) -> Result<Exported> {
    let path = path.as_ref().to_path_buf();
    run(settings, move |s, ctx| jobs::export_file(s, &path, ctx))
}

/// Like [`export`], for async code.
pub async fn export_async(settings: &Settings, path: impl AsRef<Path>) -> Result<Exported> {
    let path = path.as_ref().to_path_buf();
    run_async(settings, move |s, ctx| jobs::export_file(s, &path, ctx)).await
}

/// Like [`export`], but writes to anything.
pub fn export_to(
    settings: &Settings,
    mut out: impl std::io::Write + Send + 'static,
) -> Result<Exported> {
    run(settings, move |s, ctx| jobs::export(s, &mut out, ctx))
}

/// Reads a schema and changes nothing: that of the database `from`, or of a file such as
/// `schema.drn`, or of a directory with many. What it cannot hold is told as [`Event::Warning`].
pub fn read_schema(settings: &Settings) -> Result<Schema> {
    run(settings, schema::jobs::read)
}

/// Like [`read_schema`], for async code.
pub async fn read_schema_async(settings: &Settings) -> Result<Schema> {
    run_async(settings, schema::jobs::read).await
}

/// Writes the schema of the database `from` into the file or directory [`Settings::out`],
/// by default `schema.drn`. If there is one already, it is an error, unless
/// [`Settings::replace`] is set: then only the lines change that say something else.
pub fn init(settings: &Settings) -> Result<Init> {
    run(settings, schema::jobs::init)
}

/// Like [`init`], for async code.
pub async fn init_async(settings: &Settings) -> Result<Init> {
    run_async(settings, schema::jobs::init).await
}

/// Compares two schemas: what has to change to make `to` of `from`. Each is a database
/// or a file.
pub fn diff(settings: &Settings) -> Result<Diff> {
    run(settings, schema::jobs::diff)
}

/// Like [`diff`], for async code.
pub async fn diff_async(settings: &Settings) -> Result<Diff> {
    run_async(settings, schema::jobs::diff).await
}

/// Writes the step from the schema as it was to [`Settings::schema`] as it is, into a file
/// in [`Settings::steps`]. What nobody can know from the two is in it as a question, and
/// what somebody has answered stays.
///
/// How the schema was is in Git, or [`Settings::from`] says it: a revision, a file, a
/// directory, an archive or a database. With [`Settings::check`] and
/// [`Settings::dry_run`], it writes nothing: see [`Derived::is_done`].
pub fn derive_steps(settings: &Settings) -> Result<Derived> {
    run(settings, schema::derive::derive_steps)
}

/// Like [`derive_steps`], for async code.
pub async fn derive_steps_async(settings: &Settings) -> Result<Derived> {
    run_async(settings, schema::derive::derive_steps).await
}

/// Takes the database `from` through the steps that it has not gone yet, while programs use
/// it. Before that, it makes a backup at the places `to`.
///
/// After a step that changes what programs see, both forms are there, and programs of the
/// version before and of the new one work at the same time. Then it stops, and
/// [`finish`] removes the old form. With [`Settings::finish`], it does that at once.
///
/// If it was interrupted, the next call goes on where it was. No write waits for longer
/// than [`Settings::max_wait`].
pub fn migrate(settings: &Settings) -> Result<Migrated> {
    run(settings, migrate::work::migrate)
}

/// Like [`migrate`](crate::migrate()), for async code.
pub async fn migrate_async(settings: &Settings) -> Result<Migrated> {
    run_async(settings, migrate::work::migrate).await
}

/// Removes the form of the database `from` that is not needed any more: the old one after
/// [`migrate`](crate::migrate()), and the new one after [`rollback`]. What goes with it is
/// in a backup at the places `to` before.
///
/// Rows that do not fit are an error, unless [`Settings::set_aside`] is set.
pub fn finish(settings: &Settings) -> Result<Migrated> {
    run(settings, migrate::work::finish)
}

/// Like [`finish`], for async code.
pub async fn finish_async(settings: &Settings) -> Result<Migrated> {
    run_async(settings, migrate::work::finish).await
}

/// Undoes the last step in the database `from`. If the old form is still there, the new one
/// goes. After [`finish`], the old form comes back next to the new one, with what has been
/// written since and what the backups at the places `to` have.
pub fn rollback(settings: &Settings) -> Result<Migrated> {
    run(settings, migrate::work::rollback)
}

/// Like [`rollback`], for async code.
pub async fn rollback_async(settings: &Settings) -> Result<Migrated> {
    run_async(settings, migrate::work::rollback).await
}

/// Restores the archive `from` into the test database `to`, takes it through the steps,
/// back, and compares. See [`Rehearsed::is_same`].
pub fn rehearse(settings: &Settings) -> Result<Rehearsed> {
    run(settings, migrate::work::rehearse)
}

/// Like [`rehearse`], for async code.
pub async fn rehearse_async(settings: &Settings) -> Result<Rehearsed> {
    run_async(settings, migrate::work::rehearse).await
}

/// Writes code for [`Settings::orm`] into the file [`Settings::out`], from the schema of
/// the database `from`, or of a file. What the code cannot say is told as
/// [`Event::Warning`], and is in [`Code::limits`].
///
/// With [`Settings::check`], it writes nothing: see [`Generated::changed`]. A file that
/// was not made so is an error, unless [`Settings::replace`] is set.
pub fn generate(settings: &Settings) -> Result<Generated> {
    run(settings, code::jobs::generate)
}

/// Like [`generate`], for async code.
pub async fn generate_async(settings: &Settings) -> Result<Generated> {
    run_async(settings, code::jobs::generate).await
}
