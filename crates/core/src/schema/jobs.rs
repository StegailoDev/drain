//! What the commands do with schemas: read one, write it down, compare two.

use super::files::{self, Files};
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
    /// The file or directory. `None` if there should be none: [`Schema::to_text`] is what
    /// a file would have in it.
    pub file: Option<PathBuf>,
    /// The files that are new or changed, and those that are not needed any more.
    pub written: Vec<PathBuf>,
    pub removed: Vec<PathBuf>,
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
        let path = Path::new(text);
        if !path.is_dir()
            && let Some((schema, left_out)) = crate::jobs::schema_of_archive(path, settings)?
        {
            return Ok(Loaded {
                schema: Schema::parse(&schema).context(text)?,
                source: text.into(),
                left_out,
            });
        }
        return Ok(Loaded {
            schema: files::parse_at(path, &files::from_disk(path)?)?.schema,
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

/// How a path is written in messages and files.
pub fn shown(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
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

/// The files of a schema that is to be brought up to date. `None` if there are none.
fn existing(path: &Path, replace: bool, ctx: &Ctx) -> Result<Option<Files>> {
    let empty = |dir: fs::ReadDir| dir.flatten().next().is_none();
    if !path.exists() || path.is_dir() && fs::read_dir(path).is_ok_and(empty) {
        return Ok(None);
    }
    if !replace {
        let e = err!(Conflict, "{} is there already", path.display());
        return Err(e.with_hint(
            "--replace brings it up to date, and comments stay; drain diff shows what would change",
        ));
    }
    if !path.is_dir() {
        let read = files::from_disk(path);
        let parsed = read.and_then(|files| files::parse_at(path, &files).map(|_| files));
        return Ok(match parsed {
            Ok(files) => Some(files),
            Err(e) => {
                ctx.warn(format!("{e}; it is written anew"));
                None
            }
        });
    }
    // Other files would be lost.
    let hint = "--replace is for directories that have a schema and nothing else";
    let files = files::from_disk(path).map_err(|e| e.with_hint(hint))?;
    files::parse_at(path, &files).map_err(|e| e.with_hint(hint))?;
    Ok(Some(files))
}

pub fn init(settings: &Settings, ctx: &Ctx) -> Result<Init> {
    let file = match &settings.out {
        Some(path) if path.as_os_str() == "-" => None,
        Some(path) => Some(path.clone()),
        None => Some(match &settings.schema {
            Some(path) => path.clone(),
            None => super::derive::default_path()?,
        }),
    };
    let old = match &file {
        Some(path) => existing(path, settings.replace, ctx)?,
        None => None,
    };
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
    let (mut written, mut removed) = (Vec::new(), Vec::new());
    if let Some(path) = &file {
        let dir = path.is_dir() || path.extension().is_none() && !path.is_file();
        let new = match &old {
            Some(old) => files::update(old, &schema),
            None if dir => files::lay_out(&schema),
            None => Files::from([(String::new(), schema.to_text())]),
        };
        let old = old.unwrap_or_default();
        let full = |inside: &str| match inside {
            "" => path.clone(),
            inside => path.join(inside),
        };
        for (inside, text) in &new {
            if old.get(inside) == Some(text) {
                continue;
            }
            let file = full(inside);
            if let Some(dir) = file.parent().filter(|_| dir) {
                fs::create_dir_all(dir).context(dir.display())?;
            }
            write(&file, text, settings.replace)?;
            written.push(file);
        }
        for inside in old.keys().filter(|inside| !new.contains_key(*inside)) {
            let file = full(inside);
            fs::remove_file(&file).context(file.display())?;
            // And what it was in, if it was the last there.
            if let Some(dir) = file.parent().filter(|dir| dir != path) {
                let _ = fs::remove_dir(dir);
            }
            removed.push(file);
        }
    }
    Ok(Init {
        file,
        written,
        removed,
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
