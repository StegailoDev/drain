//! What the commands do with schemas: read one, write it down, compare two.

use super::{Change, Schema};
use crate::engine;
use crate::error::{Context, Result, bail, err};
use crate::event::Ctx;
use crate::settings::{Secret, Settings};
use crate::source::Source;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// What [`init`](crate::init) has done.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Init {
    /// The file. `None` if there should be none: [`Schema::to_text`] is what it would
    /// have in it.
    pub file: Option<PathBuf>,
    pub schema: Schema,
    /// What the format has no word for, and is in the file as SQL.
    pub as_sql: Vec<String>,
    /// What is in the database, but not in the file.
    pub left_out: Vec<String>,
}

/// What [`diff`](crate::diff) has found.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Diff {
    /// The two sides, without passwords.
    pub from: String,
    pub to: String,
    pub fingerprints: [String; 2],
    pub changes: Vec<Change>,
}

impl Diff {
    pub fn is_same(&self) -> bool {
        self.changes.is_empty()
    }
}

pub struct Loaded {
    pub schema: Schema,
    /// Where it is from, for people.
    pub source: String,
    pub left_out: Vec<String>,
}

/// The schema of a database, or that in a file.
pub fn load(from: &Secret, settings: &Settings, ctx: &Ctx) -> Result<Loaded> {
    let text = from.expose();
    let Some(source) = Source::parse(text)? else {
        if let Some((scheme, _)) = text.split_once("://") {
            bail!(Usage, "{scheme}:// is neither a database nor a file");
        }
        if let Some((schema, left_out)) = crate::jobs::schema_of_archive(Path::new(text), settings)?
        {
            return Ok(Loaded {
                schema: Schema::parse(&schema).context(text)?,
                source: text.into(),
                left_out,
            });
        }
        let bytes = fs::read(text).context(text)?;
        let schema = String::from_utf8(bytes)
            .map_err(|_| err!(Syntax, "this is no text"))
            .and_then(|text| Schema::parse(&text))
            .context(text)?;
        return Ok(Loaded {
            schema,
            source: text.into(),
            left_out: Vec::new(),
        });
    };
    engine::supports(source.kind, settings, &["tools", "ssh", "container"])?;
    let found = engine::open(&source, settings, false, ctx)?.schema()?;
    if !found.left_out.is_empty() {
        ctx.warn(format!(
            "this is in {source}, but not in the schema that drain has read: {}",
            found.left_out.join(", ")
        ));
    }
    Ok(Loaded {
        schema: found.schema,
        source: source.to_string(),
        left_out: found.left_out,
    })
}

pub fn from_of(settings: &Settings) -> Result<&Secret> {
    let from = settings.from.as_ref();
    from.ok_or_else(|| err!(Usage, "say which database or file: from"))
}

pub fn read(settings: &Settings, ctx: &Ctx) -> Result<Schema> {
    Ok(load(from_of(settings)?, settings, ctx)?.schema)
}

/// Writes a file, or leaves it as it was.
pub fn write(path: &Path, text: &str, replace: bool) -> Result<()> {
    if !replace {
        let mut options = fs::File::options();
        let file = options.write(true).create_new(true).open(path);
        return file
            .and_then(|mut file| file.write_all(text.as_bytes()))
            .context(path.display());
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".drain-part");
    let part = path.with_file_name(name);
    let written = fs::write(&part, text).and_then(|()| fs::rename(&part, path));
    if written.is_err() {
        let _ = fs::remove_file(&part);
    }
    written.context(path.display())
}

pub fn init(settings: &Settings, ctx: &Ctx) -> Result<Init> {
    let file = match &settings.out {
        Some(path) if path.as_os_str() == "-" => None,
        Some(path) => Some(path.clone()),
        None => Some(PathBuf::from("schema.drn")),
    };
    if let Some(path) = &file
        && !settings.replace
        && path.exists()
    {
        let e = err!(Conflict, "{} is there already", path.display());
        return Err(e.with_hint("--replace writes over it; drain diff shows what would change"));
    }
    let Loaded {
        schema, left_out, ..
    } = load(from_of(settings)?, settings, ctx)?;
    let of_tables = schema.tables.iter().flat_map(|t| {
        let names = t.constraints.iter();
        names.map(|c| format!("constraint {} of {}", c.name, t.name))
    });
    let other = schema
        .other
        .iter()
        .map(|o| format!("{} {}", o.kind, o.name));
    let as_sql: Vec<String> = of_tables.chain(other).collect();
    if !as_sql.is_empty() {
        ctx.warn(format!(
            "kept as SQL, as the format has no words for it: {}",
            as_sql.join(", ")
        ));
    }
    if let Some(path) = &file {
        write(path, &schema.to_text(), settings.replace)?;
    }
    Ok(Init {
        file,
        schema,
        as_sql,
        left_out,
    })
}

pub fn diff(settings: &Settings, ctx: &Ctx) -> Result<Diff> {
    let [to] = &settings.to[..] else {
        bail!(Usage, "say what to compare with: to");
    };
    let from = load(from_of(settings)?, settings, ctx)?;
    let to = load(to, settings, ctx)?;
    Ok(Diff {
        fingerprints: [from.schema.fingerprint(), to.schema.fingerprint()],
        changes: from.schema.changes(&to.schema),
        from: from.source,
        to: to.source,
    })
}
