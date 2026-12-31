//! What drain does with each kind of database.

mod postgres;
#[cfg(feature = "sqlite")]
mod sqlite;

use crate::catalog::Part;
use crate::error::{Result, bail};
use crate::event::Ctx;
use crate::settings::{Settings, Tools};
use crate::source::{Kind, Source};
use std::io::{Read, Write};

/// What a database says about itself.
#[derive(Clone, Debug, Default)]
pub struct Info {
    pub version: String,
    /// How the connection is protected, if there is one.
    pub tls: Option<String>,
    /// Bytes that the data takes there.
    pub size: Option<u64>,
    /// The program that makes dumps.
    pub tool: Option<String>,
}

pub trait Engine {
    fn info(&self) -> Result<Info>;

    /// The dumps that a backup consists of.
    fn parts(&self) -> Result<Vec<Part>>;

    fn dump(&self, part: &Part, out: &mut dyn Write) -> Result<()>;

    /// What is in the way of restoring a dump, if anything is.
    fn occupied(&self, part: &Part) -> Result<Option<String>>;

    fn restore(&self, part: &Part, input: &mut dyn Read) -> Result<()>;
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
        Kind::Postgres => Ok(Box::new(postgres::Postgres::new(
            source, settings, repeatable, ctx,
        )?)),
        #[cfg(feature = "sqlite")]
        Kind::Sqlite => Ok(Box::new(sqlite::Sqlite::new(source, settings, ctx)?)),
        kind => bail!(Usage, "this drain was built without {kind}"),
    }
}

/// Fails for settings that a kind of database cannot follow, rather than to leave
/// something out silently.
fn supports(kind: Kind, settings: &Settings, names: &[&str]) -> Result<()> {
    let s = settings;
    let given = [
        ("database", !s.databases.is_empty()),
        ("table", !s.tables.is_empty()),
        ("exclude-table", !s.exclude_tables.is_empty()),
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
