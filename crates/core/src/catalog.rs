//! What is at a place. Every backup, a *run*, has a description there:
//!
//! ```text
//! NAME-ID.sql.zst          a full backup, an ordinary file
//! runs/NAME-ID.json        what it is, written last: without it, there is no backup
//! runs/NAME-ID.idx         only of incremental ones: which pieces make the dump
//! packs/NAME-ID/00001      only of incremental ones: pieces that were new then
//! ```
//!
//! An ID is the time, `20261231T030000Z`. The descriptions hold no settings.

use crate::error::{Context, Result, bail, err};
use crate::place::{Listing, Place};
use crate::sys;
use serde_json::{Value, json};
use std::fs::{File, TryLockError};
use std::path::Path;
use std::time::Duration;

pub const RUNS: &str = "runs";
pub const PACKS: &str = "packs";
const ID_LEN: usize = 16;

pub fn valid_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with(['.', '-']) && name.chars().all(valid_char)
}

/// `20261231T030000Z`
pub fn id_of(time: i64) -> String {
    let (year, month, day) = sys::civil(time.div_euclid(86400));
    let s = time.rem_euclid(86400);
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    format!("{year:04}{month:02}{day:02}T{h:02}{m:02}{s:02}Z")
}

pub fn time_of(id: &str) -> Option<i64> {
    let b = id.as_bytes();
    if b.len() != ID_LEN || b[8] != b'T' || b[15] != b'Z' {
        return None;
    }
    let n = |range: std::ops::Range<usize>| -> Option<i64> {
        let digits = id.get(range)?;
        digits
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| digits.parse().ok())?
    };
    let day = sys::days(n(0..4)?, n(4..6)?, n(6..8)?);
    Some(day * 86400 + n(9..11)? * 3600 + n(11..13)? * 60 + n(13..15)?)
}

/// One of the dumps that a backup consists of, such as a database.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Part {
    /// The database, if the dump is of a single one.
    pub database: Option<String>,
    /// `custom`, `sql`, `rdb`; `globals` for roles.
    pub format: String,
    /// Ending of its file: `dump`, `sql`.
    pub ext: String,
    /// Bytes of the dump itself.
    pub size: u64,
}

impl Part {
    pub(crate) fn new(database: Option<&str>, format: &str, ext: &str) -> Self {
        Self {
            database: database.map(str::to_string),
            format: format.into(),
            ext: ext.into(),
            size: 0,
        }
    }

    pub(crate) fn as_json(&self) -> Value {
        json!({
            "database": self.database,
            "format": self.format,
            "ext": self.ext,
            "size": self.size,
        })
    }
}

/// A file at the place that belongs to a backup.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct StoredFile {
    pub path: String,
    pub size: u64,
    /// BLAKE3, in hexadecimal digits.
    pub hash: String,
}

/// A backup at a place.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Run {
    pub name: String,
    /// When it was started, in UTC: `20261231T030000Z`.
    pub id: String,
    pub incremental: bool,
    /// `postgres`, `mysql` and so on.
    pub engine: String,
    /// Version of the database.
    pub version: String,
    /// The URL of the database without password.
    pub source: String,
    pub parts: Vec<Part>,
    /// Those of a full backup, in the order of `parts`; the index and all packs of an
    /// incremental one, also those that older backups have stored.
    pub files: Vec<StoredFile>,
    /// Bytes that this backup has added to the place.
    pub stored: u64,
    pub encrypted: bool,
    /// If it was made for a migration: the name of the step, where it begins and ends, and
    /// what the backup is for.
    pub step: Option<String>,
}

impl Run {
    /// `shop-20261231T030000Z`
    pub fn label(&self) -> String {
        format!("{}-{}", self.name, self.id)
    }

    /// Seconds since 1970.
    pub fn time(&self) -> i64 {
        time_of(&self.id).unwrap_or_default()
    }

    /// Bytes of the dumps, before compression.
    pub fn size(&self) -> u64 {
        self.parts.iter().map(|p| p.size).sum()
    }

    /// Backups that are counted together when old ones are removed.
    pub(crate) fn series(&self) -> (&str, bool) {
        (&self.name, self.incremental)
    }

    pub(crate) fn description(&self) -> String {
        format!("{RUNS}/{}.json", self.label())
    }

    pub(crate) fn index(&self) -> Option<&StoredFile> {
        let index = |f: &&StoredFile| f.path.starts_with("runs/");
        self.files.iter().find(index)
    }

    /// The same as in its description at the place.
    pub fn to_json(&self) -> String {
        self.as_json().to_string()
    }

    pub(crate) fn as_json(&self) -> Value {
        let parts = self.parts.iter().map(Part::as_json);
        let files = self.files.iter().map(|f| json!([f.path, f.size, f.hash]));
        let mut all = json!({
            "drain": 1,
            "name": self.name,
            "id": self.id,
            "mode": if self.incremental { "incremental" } else { "full" },
            "engine": self.engine,
            "version": self.version,
            "source": self.source,
            "size": self.size(),
            "stored": self.stored,
            "encrypted": self.encrypted,
            "parts": parts.collect::<Vec<_>>(),
            "files": files.collect::<Vec<_>>(),
        });
        if let Some(step) = &self.step {
            all["step"] = json!(step);
        }
        all
    }

    /// Whoever can write to the place can write anything into the description, so
    /// paths are only taken if they are such that drain gives.
    pub(crate) fn parse(text: &str) -> Result<Self> {
        let v: Value = serde_json::from_str(text).map_err(|e| err!(Corrupt, "{e}"))?;
        match v["drain"].as_u64() {
            Some(1) => {}
            Some(n) => bail!(Incompatible, "it needs a newer drain (format {n})"),
            None => bail!(Corrupt, "it is no description of a backup"),
        }
        let missing = |key: &str| err!(Corrupt, "{key} is missing or wrong");
        let text = |v: &Value, key: &str| {
            v[key]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| missing(key))
        };
        let number = |v: &Value, key: &str| v[key].as_u64().ok_or_else(|| missing(key));
        let list = |key: &str| v[key].as_array().ok_or_else(|| missing(key));
        let mut run = Self {
            name: text(&v, "name")?,
            id: text(&v, "id")?,
            incremental: v["mode"] == "incremental",
            engine: text(&v, "engine")?,
            version: text(&v, "version")?,
            source: text(&v, "source")?,
            parts: Vec::new(),
            files: Vec::new(),
            stored: number(&v, "stored")?,
            encrypted: v["encrypted"] == true,
            step: v["step"].as_str().map(str::to_string),
        };
        if !valid_name(&run.name) || time_of(&run.id).is_none() {
            return Err(missing("name"));
        }
        for p in list("parts")? {
            let part = Part {
                database: p["database"].as_str().map(str::to_string),
                format: text(p, "format")?,
                ext: text(p, "ext")?,
                size: number(p, "size")?,
            };
            if !valid_name(&part.ext) {
                return Err(missing("ext"));
            }
            run.parts.push(part);
        }
        for f in list("files")? {
            let (Some(path), Some(size), Some(hash)) =
                (f[0].as_str(), f[1].as_u64(), f[2].as_str())
            else {
                return Err(missing("files"));
            };
            if !run.may_own(path) {
                bail!(
                    Corrupt,
                    "it names the file {path}, which is none of its own"
                );
            }
            run.files.push(StoredFile {
                path: path.into(),
                size,
                hash: hash.into(),
            });
        }
        if !run.incremental && run.files.len() != run.parts.len() {
            return Err(missing("files"));
        }
        Ok(run)
    }

    fn may_own(&self, path: &str) -> bool {
        let mut names = path.split('/');
        let safe = names.clone().all(valid_name);
        let depth = names.clone().count();
        safe && match (self.incremental, names.next()) {
            (true, Some(PACKS)) => depth == 3,
            (true, Some(RUNS)) => {
                depth == 2 && path.starts_with(&format!("{RUNS}/{}.idx", self.label()))
            }
            (false, _) => depth == 1 && path.starts_with(&self.label()),
            _ => false,
        }
    }
}

/// All backups at a place, the newest first, and all files.
pub struct Catalog {
    pub runs: Vec<Run>,
    pub files: Listing,
}

impl Catalog {
    /// Descriptions are kept in `cache`, so that only new ones are fetched.
    pub fn load(place: &Place, cache: &Path, ctx: &crate::event::Ctx) -> Result<Self> {
        let files = place.list()?;
        let mut runs = Vec::new();
        let described = |path: &str| {
            let name = path.strip_prefix("runs/")?.strip_suffix(".json")?;
            valid_name(name).then(|| name.to_string())
        };
        let labels: Vec<_> = files.keys().filter_map(|path| described(path)).collect();
        if !labels.is_empty() {
            let dir = cache.join(RUNS);
            let _turn = turn(cache, ctx)?;
            place.mirror(RUNS, "*.idx*", &dir)?;
            for label in labels {
                let read = std::fs::read_to_string(dir.join(format!("{label}.json")));
                match read.map_err(Into::into).and_then(|text| Run::parse(&text)) {
                    Ok(run) if run.label() == label => runs.push(run),
                    Ok(_) => ctx.warn(format!("runs/{label}.json describes another backup")),
                    Err(e) => ctx.warn(format!("runs/{label}.json: {e}")),
                }
            }
        }
        runs.sort_by(|a, b| (&b.id, &b.name).cmp(&(&a.id, &a.name)));
        Ok(Self { runs, files })
    }

    /// The newest backup, or the one that `wanted` names: an ID, the beginning of one,
    /// a name, or both as in `shop-20261231T030000Z`.
    pub fn find(&self, wanted: Option<&str>, place: &str) -> Result<&Run> {
        let Some(wanted) = wanted.filter(|w| *w != "latest") else {
            let names: std::collections::BTreeSet<_> = self.runs.iter().map(|r| &r.name).collect();
            if names.len() > 1 {
                let names: Vec<_> = names.into_iter().map(String::as_str).collect();
                let e = err!(
                    Usage,
                    "{place} has backups of several databases: {}",
                    names.join(", ")
                );
                return Err(e.with_hint(format!("say which one: {place}#{}", names[0])));
            }
            let none = || err!(NotFound, "there are no backups at {place}");
            return self.runs.first().ok_or_else(none);
        };
        let exact = self
            .runs
            .iter()
            .find(|r| r.label() == wanted || r.name == wanted);
        if let Some(run) = exact {
            return Ok(run);
        }
        let mut found = self.runs.iter().filter(|r| r.id.starts_with(wanted));
        match (found.next(), found.next()) {
            (Some(run), None) => Ok(run),
            (Some(_), Some(_)) => bail!(Usage, "several backups at {place} begin with {wanted}"),
            _ => {
                let e = err!(NotFound, "there is no backup {wanted} at {place}");
                Err(e.with_hint(format!("drain list {place}")))
            }
        }
    }
}

/// Waits until no other drain brings the cache of this place up to date. Each would remove
/// what the other has not finished.
fn turn(cache: &Path, ctx: &crate::event::Ctx) -> Result<File> {
    let path = cache.join("turn");
    let open = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path);
    let file = open.context(path.display())?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => ctx.pause(Duration::from_millis(20))?,
            Err(TryLockError::Error(e)) => return Err(e).context(path.display()),
        }
    }
}

/// Directory in the cache for a place.
pub fn cache_of(place: &Place) -> Result<std::path::PathBuf> {
    let dir = sys::cache_dir().join(place.id());
    std::fs::create_dir_all(&dir).context(dir.display())?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn run(name: &str, id: &str, incremental: bool) -> Run {
        Run {
            name: name.into(),
            id: id.into(),
            incremental,
            engine: "postgres".into(),
            version: "18.1".into(),
            source: "postgres://h/x".into(),
            parts: vec![Part::new(Some("x"), "custom", "dump")],
            files: vec![StoredFile {
                path: match incremental {
                    true => format!("packs/{name}-{id}/00001"),
                    false => format!("{name}-{id}.dump"),
                },
                size: 5,
                hash: "ab".into(),
            }],
            stored: 5,
            encrypted: false,
            step: None,
        }
    }

    #[test]
    fn ids() {
        assert_eq!(id_of(1_798_686_000), "20261231T030000Z");
        for time in [0, 1_798_686_061, 951_782_400] {
            assert_eq!(time_of(&id_of(time)), Some(time));
        }
        assert_eq!(time_of("20261231T0300"), None);
        assert_eq!(time_of("2026123aT030000Z"), None);
    }

    #[test]
    fn descriptions() {
        for incremental in [false, true] {
            let r = run("my-app", "20261231T030000Z", incremental);
            assert_eq!(Run::parse(&r.to_json()).unwrap(), r);
            for path in [
                "../x",
                "/etc/passwd",
                "other.dump",
                "packs/../../x",
                "packs/a",
                "runs/x.json",
            ] {
                let mut bad = r.clone();
                bad.files[0].path = path.into();
                assert!(Run::parse(&bad.to_json()).is_err(), "{path}");
            }
        }
        assert!(
            Run::parse("{\"drain\":2}")
                .unwrap_err()
                .to_string()
                .contains("newer")
        );
    }

    #[test]
    fn finds() {
        let all = |runs| Catalog {
            runs,
            files: Listing::new(),
        };
        let c = all(vec![
            run("a", "20261231T030000Z", false),
            run("a", "20261230T030000Z", true),
        ]);
        assert_eq!(c.find(None, "p").unwrap().id, "20261231T030000Z");
        assert_eq!(
            c.find(Some("20261230"), "p").unwrap().id,
            "20261230T030000Z"
        );
        assert_eq!(c.find(Some("a"), "p").unwrap().id, "20261231T030000Z");
        assert_eq!(
            c.find(Some("2026"), "p").unwrap_err().kind(),
            crate::ErrorKind::Usage
        );
        assert_eq!(
            c.find(Some("2025"), "p").unwrap_err().kind(),
            crate::ErrorKind::NotFound
        );
        let c = all(vec![
            run("a", "20261231T030000Z", false),
            run("b", "20261230T030000Z", false),
        ]);
        assert!(c.find(None, "p").is_err());
        assert_eq!(c.find(Some("b"), "p").unwrap().name, "b");
    }
}
