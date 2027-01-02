//! What drain does with each kind of database.

mod mongodb;
mod mysql;
mod postgres;
mod redis;
#[cfg(feature = "sqlite")]
mod sqlite;

use crate::archive::Archive;
use crate::catalog::Part;
use crate::error::{Result, bail};
use crate::event::Ctx;
use crate::migrate::Online;
use crate::schema::Schema;
use crate::settings::{Settings, Tools};
use crate::source::{Kind, Source};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// What a database says about itself.
#[derive(Clone, Debug, Default)]
pub struct Info {
    /// If it is not the one in the URL.
    pub kind: Option<Kind>,
    pub version: String,
    /// How the connection is protected, if there is one.
    pub tls: Option<String>,
    /// Bytes that the data takes there.
    pub size: Option<u64>,
    /// The program that makes dumps.
    pub tool: Option<String>,
}

/// The schema of a database.
#[derive(Debug, Default)]
pub struct Found {
    pub schema: Schema,
    /// What is there, but neither in the model nor as SQL, such as `operator class x`.
    pub left_out: Vec<String>,
}

pub trait Engine {
    fn info(&self) -> Result<Info>;

    /// Reads the schema, and changes nothing.
    fn schema(&self) -> Result<Found> {
        bail!(Usage, "drain can read schemas of PostgreSQL only, so far")
    }

    /// For changes while programs use the database. Only one drain at a time gets it.
    fn online(&self) -> Result<Box<dyn Online + '_>> {
        bail!(Usage, "drain can migrate PostgreSQL only, so far")
    }

    /// The dumps that a backup consists of.
    fn parts(&self) -> Result<Vec<Part>>;

    fn dump(&self, part: &Part, out: &mut dyn Write) -> Result<()>;

    /// What is in the way of restoring a dump, if anything is.
    fn occupied(&self, part: &Part) -> Result<Option<String>>;

    fn restore(&self, part: &Part, input: &mut dyn Read) -> Result<()>;

    /// Like [`occupied`](Self::occupied), for what the settings want of an archive.
    fn occupied_by(&self, part: &Part, _: &Archive) -> Result<Option<String>> {
        self.occupied(part)
    }

    /// Restores what the settings want of an archive.
    fn load(&self, _: &Part, _: &Archive) -> Result<()> {
        bail!(
            Incompatible,
            "an archive of the format drain is for PostgreSQL"
        )
    }
}

/// `repeatable` asks for dumps that change as little as the data does, for
/// incremental backups.
pub fn open(
    source: &Source,
    settings: &Settings,
    repeatable: bool,
    ctx: &Ctx,
) -> Result<Box<dyn Engine>> {
    match source.kind {
        Kind::Mysql | Kind::Mariadb => Ok(Box::new(mysql::Mysql::new(source, settings, ctx)?)),
        Kind::Mongodb => Ok(Box::new(mongodb::Mongodb::new(
            source, settings, repeatable, ctx,
        )?)),
        Kind::Redis | Kind::Valkey => Ok(Box::new(redis::Redis::new(source, settings, ctx)?)),
        Kind::Postgres => Ok(Box::new(postgres::Postgres::new(
            source, settings, repeatable, ctx,
        )?)),
        #[cfg(feature = "sqlite")]
        Kind::Sqlite => Ok(Box::new(sqlite::Sqlite::new(source, settings, ctx)?)),
        #[cfg(not(feature = "sqlite"))]
        kind => bail!(Usage, "this drain was built without {kind}"),
    }
}

/// Fails for settings that a kind of database cannot follow, rather than to leave
/// something out silently.
pub fn supports(kind: Kind, settings: &Settings, names: &[&str]) -> Result<()> {
    let s = settings;
    let given = [
        ("database", !s.databases.is_empty()),
        ("table", !s.tables.is_empty()),
        ("exclude-table", !s.exclude_tables.is_empty()),
        ("column", !s.columns.is_empty()),
        ("schema-only", s.schema_only),
        ("data-only", s.data_only),
        ("globals", s.globals),
        ("jobs", s.jobs > 1),
        ("tools", s.tools != Tools::Auto),
        ("tool-version", s.tool_version.is_some()),
        ("tool-arg", !s.tool_args.is_empty()),
        ("ssh", s.ssh.is_some()),
        ("container", s.container.is_some()),
    ];
    for (name, given) in given {
        if given && !names.contains(&name) {
            bail!(Usage, "{name} does not work with {kind}");
        }
    }
    Ok(())
}

/// The format that was asked for, or the first one.
fn choose<'a>(kind: Kind, wanted: Option<&str>, formats: &[&'a str]) -> Result<&'a str> {
    let Some(wanted) = wanted else {
        return Ok(formats[0]);
    };
    match formats.iter().find(|f| **f == wanted) {
        Some(format) => Ok(format),
        None => bail!(
            Usage,
            "{kind} has the formats {}, not {wanted}",
            formats.join(", ")
        ),
    }
}

/// Puts all files of a directory into a tar that only depends on their contents.
fn pack(dir: &Path, out: &mut dyn Write) -> Result<()> {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut dirs = vec![PathBuf::new()];
    while let Some(sub) = dirs.pop() {
        for entry in fs::read_dir(dir.join(&sub))?.flatten() {
            let list = if entry.file_type()?.is_dir() {
                &mut dirs
            } else {
                &mut files
            };
            list.push(sub.join(entry.file_name()));
        }
    }
    // Dumps of PostgreSQL are recognized by their table of contents.
    files.sort_by_key(|f| (f.as_os_str() != "toc.dat", f.clone()));
    let mut tar = tar::Builder::new(out);
    for path in files {
        let mut file = fs::File::open(dir.join(&path))?;
        let mut header = tar::Header::new_gnu();
        header.set_size(file.metadata()?.len());
        header.set_mode(0o600);
        tar.append_data(&mut header, &path, &mut file)?;
    }
    Ok(tar.into_inner()?.flush()?)
}
