//! Everything a job can be told. The names in [`Settings::set`] are those of the
//! command's options, of the lines in a settings file, and of the C library.

use crate::error::{Context, Error, Result, bail, err};
use crate::event::{Cancel, Events};
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

/// A password or key. It is not shown in debug output.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value itself, which nothing else shows.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(…)")
    }
}

/// How files are compressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compress {
    None,
    /// Level 1 to 9.
    Gzip(u32),
    /// Level 1 to 22.
    Zstd(i32),
}

impl Compress {
    fn parse(s: &str) -> Result<Self> {
        let (name, level) = match s.split_once(':') {
            Some((name, level)) => (name, Some(level)),
            None => (s, None),
        };
        let level = |default: u32, highest: u32| match level {
            None => Ok(default),
            Some(l) => match l.parse() {
                Ok(l) if (1..=highest).contains(&l) => Ok(l),
                _ => Err(err!(Usage, "{name} has the levels 1 to {highest}, not {l}")),
            },
        };
        match name {
            "none" if level(0, 0).is_ok_and(|l| l == 0) => Ok(Self::None),
            "gzip" => Ok(Self::Gzip(level(6, 9)?)),
            "zstd" => Ok(Self::Zstd(level(3, 22)? as i32)),
            _ => bail!(
                Usage,
                "expected none, gzip, gzip:1-9, zstd or zstd:1-22, got {s:?}"
            ),
        }
    }
}

impl fmt::Display for Compress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("none"),
            Self::Gzip(level) => write!(f, "gzip:{level}"),
            Self::Zstd(level) => write!(f, "zstd:{level}"),
        }
    }
}

/// Which backups stay. One stays if any of the rules wants it, and the newest one
/// always does. Without rules, all stay.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Keep {
    /// The newest ones.
    pub last: Option<u32>,
    /// The newest one of each of so many days, weeks, months or years that have any.
    pub daily: Option<u32>,
    pub weekly: Option<u32>,
    pub monthly: Option<u32>,
    pub yearly: Option<u32>,
    /// All that are not older.
    pub within: Option<Duration>,
}

impl Keep {
    /// There are no rules.
    pub fn everything(&self) -> bool {
        *self == Self::default()
    }
}

/// Where the programs of the databases come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tools {
    /// The first of the others that works, in this order.
    #[default]
    Auto,
    /// What is installed.
    System,
    /// Packages of the database's makers, unpacked into drain's own directory.
    Download,
    /// Compiled from source with the C compiler of this computer.
    Build,
    /// The official image, run by Docker.
    Docker,
}

/// Everything a job can be told. Start from [`Settings::new`] or
/// [`Settings::default`] and change what you need.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Settings {
    /// The database: a URL, or the path of an SQLite file. `env:NAME` and
    /// `file:PATH` take it from there.
    pub from: Option<Secret>,
    /// Places for the backups, as dsync knows them. To restore, the database.
    pub to: Vec<Secret>,
    /// What the backups are called. By default, after the database.
    pub name: Option<String>,
    /// Store only what the last backup did not have.
    pub incremental: bool,
    pub format: Option<String>,
    /// By default, zstd at level 3; for a single dump, what its file name says.
    pub compress: Option<Compress>,
    pub compress_threads: u32,
    /// Let zstd look for repetitions in the last 128 MiB.
    pub compress_long: bool,
    pub keep: Keep,
    /// Public keys, `age1…` or `age1pq…`.
    pub encrypt_to: Vec<String>,
    pub password: Option<Secret>,
    /// Private keys, or files with some, to read encrypted backups.
    pub identity: Vec<Secret>,
    /// Only these databases.
    pub databases: Vec<String>,
    pub tables: Vec<String>,
    pub exclude_tables: Vec<String>,
    /// Only these columns of one table, out of an archive of the format `drain`.
    pub columns: Vec<String>,
    pub schema_only: bool,
    pub data_only: bool,
    /// Also store roles and other things that belong to no database.
    pub globals: bool,
    pub jobs: u32,
    pub timeout: Option<Duration>,
    pub temp_dir: Option<PathBuf>,
    /// Average size of the pieces that incremental backups look for.
    pub chunk_size: usize,
    /// Size of the files that these pieces are stored in.
    pub pack_size: usize,
    pub tools: Tools,
    pub tool_version: Option<String>,
    /// Passed on to the program that makes or restores the dump.
    pub tool_args: Vec<String>,
    /// `user@host` to reach the database through.
    pub ssh: Option<String>,
    /// A running Docker container whose programs are used.
    pub container: Option<String>,
    /// Restore over data that is there.
    pub replace: bool,
    /// Only tell what would be removed or written.
    pub dry_run: bool,
    /// The file for a schema or for code, or `-` for none.
    pub out: Option<PathBuf>,
    /// The schema that people edit, a file or a directory. By default, `schema` if there
    /// is such a directory, else `schema.drn`.
    pub schema: Option<PathBuf>,
    /// The directory with its steps. By default, `steps` beside it.
    pub steps: Option<PathBuf>,
    /// What code is made for.
    pub orm: Option<crate::Orm>,
    /// Write nothing, and tell whether the code or the step is up to date.
    pub check: bool,
    /// How long programs may have to wait for one piece of a migration.
    pub max_wait: Duration,
    /// How long a migration looks for a moment in which such a piece fits.
    pub give_up: Duration,
    /// Do not wait between the two halves of a step: one form is enough.
    pub finish: bool,
    /// Take rows out that do not fit. They are in the archive then.
    pub set_aside: bool,
    /// How to reach the places.
    pub place: dsync::Config,
    pub(crate) s3_keys: crate::remote::s3::Keys,
    /// What a backup is made for, if it is a migration.
    pub(crate) step: Option<String>,
    pub events: Events,
    pub cancel: Cancel,
}

impl Default for Settings {
    fn default() -> Self {
        let mut place = dsync::Config::default();
        place.retries = 3;
        Self {
            from: None,
            to: Vec::new(),
            name: None,
            incremental: false,
            format: None,
            compress: None,
            compress_threads: 1,
            compress_long: false,
            keep: Keep::default(),
            encrypt_to: Vec::new(),
            password: None,
            identity: Vec::new(),
            databases: Vec::new(),
            tables: Vec::new(),
            exclude_tables: Vec::new(),
            columns: Vec::new(),
            schema_only: false,
            data_only: false,
            globals: false,
            jobs: 1,
            timeout: None,
            temp_dir: None,
            chunk_size: 64 << 10,
            pack_size: 32 << 20,
            tools: Tools::Auto,
            tool_version: None,
            tool_args: Vec::new(),
            ssh: None,
            container: None,
            replace: false,
            dry_run: false,
            out: None,
            schema: None,
            steps: None,
            orm: None,
            check: false,
            max_wait: Duration::from_secs(5),
            give_up: Duration::from_secs(600),
            finish: false,
            set_aside: false,
            place,
            s3_keys: Default::default(),
            step: None,
            events: Events::default(),
            cancel: Cancel::default(),
        }
    }
}

/// The names that [`Settings::set`] knows, and what kind of value each takes.
pub const NAMES: &[(&str, ValueKind)] = &[
    ("from", ValueKind::One),
    ("to", ValueKind::Many),
    ("name", ValueKind::One),
    ("full", ValueKind::Switch),
    ("incremental", ValueKind::Switch),
    ("format", ValueKind::One),
    ("compress", ValueKind::One),
    ("compress-threads", ValueKind::One),
    ("compress-long", ValueKind::Switch),
    ("keep", ValueKind::One),
    ("daily", ValueKind::One),
    ("weekly", ValueKind::One),
    ("monthly", ValueKind::One),
    ("yearly", ValueKind::One),
    ("keep-for", ValueKind::One),
    ("encrypt-to", ValueKind::Many),
    ("password", ValueKind::One),
    ("identity", ValueKind::Many),
    ("database", ValueKind::Many),
    ("table", ValueKind::Many),
    ("exclude-table", ValueKind::Many),
    ("column", ValueKind::Many),
    ("schema-only", ValueKind::Switch),
    ("data-only", ValueKind::Switch),
    ("globals", ValueKind::Switch),
    ("jobs", ValueKind::One),
    ("timeout", ValueKind::One),
    ("retries", ValueKind::One),
    ("temp-dir", ValueKind::One),
    ("chunk-size", ValueKind::One),
    ("pack-size", ValueKind::One),
    ("tools", ValueKind::One),
    ("tool-version", ValueKind::One),
    ("tool-arg", ValueKind::Many),
    ("ssh", ValueKind::One),
    ("container", ValueKind::One),
    ("replace", ValueKind::Switch),
    ("dry-run", ValueKind::Switch),
    ("out", ValueKind::One),
    ("schema", ValueKind::One),
    ("steps", ValueKind::One),
    ("orm", ValueKind::One),
    ("check", ValueKind::Switch),
    ("max-wait", ValueKind::One),
    ("give-up", ValueKind::One),
    ("finish", ValueKind::Switch),
    ("set-aside", ValueKind::Switch),
    // The rest goes to dsync.
    ("s3-endpoint", ValueKind::One),
    ("s3-region", ValueKind::One),
    ("s3-profile", ValueKind::One),
    ("s3-access-key", ValueKind::One),
    ("s3-secret-key", ValueKind::One),
    ("s3-session-token", ValueKind::One),
    ("place-ssh", ValueKind::One),
    ("place-token", ValueKind::One),
    ("place-fingerprint", ValueKind::One),
    ("remote-dsync", ValueKind::One),
    ("connections", ValueKind::One),
    ("bwlimit", ValueKind::One),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    /// `true` or `false`; as an option of the command, it has no value.
    Switch,
    One,
    /// May be given several times.
    Many,
}

impl Settings {
    /// Settings for a backup of `from` to `to`.
    pub fn new(from: &str, to: &str) -> Result<Self> {
        let mut settings = Self::default();
        settings.set("from", from)?;
        settings.set("to", to)?;
        Ok(settings)
    }

    /// Changes a setting by its name, see [`NAMES`]. Those of the kind
    /// [`ValueKind::Many`] add a value.
    ///
    /// `env:NAME` and `file:PATH` take the values of `from`, `to`, `password`,
    /// `identity`, `encrypt-to`, `place-token` and of the S3 keys from there.
    pub fn set(&mut self, name: &str, value: &str) -> Result<()> {
        self.apply(name, value).context(name)
    }

    /// Forgets the values of a setting that may have several.
    pub fn clear(&mut self, name: &str) {
        let list = match name {
            "to" => return self.to.clear(),
            "encrypt-to" => &mut self.encrypt_to,
            "database" => &mut self.databases,
            "table" => &mut self.tables,
            "exclude-table" => &mut self.exclude_tables,
            "column" => &mut self.columns,
            "tool-arg" => &mut self.tool_args,
            "identity" => return self.identity.clear(),
            _ => return,
        };
        list.clear();
    }

    /// Reads settings from text: a name and a value on every line, and comments
    /// after `#` at the start of one.
    pub fn read(&mut self, text: &str) -> Result<()> {
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (name, value) = line
                .split_once(char::is_whitespace)
                .unwrap_or((line, "true"));
            self.set(name, value.trim())
                .context(format_args!("line {}", n + 1))?;
        }
        Ok(())
    }

    fn apply(&mut self, name: &str, value: &str) -> Result<()> {
        let count = || number(value).map(Some);
        match name {
            "from" => self.from = Some(secret(value)?),
            "to" => self.to.push(secret(value)?),
            "name" => {
                if !crate::catalog::valid_name(value) {
                    bail!(
                        Usage,
                        "only letters, digits, '.', '_' and '-' are allowed, not {value:?}"
                    );
                }
                self.name = Some(value.into());
            }
            "full" => self.incremental = !flag(value)?,
            "incremental" => self.incremental = flag(value)?,
            "format" => self.format = Some(value.into()),
            "compress" => self.compress = Some(Compress::parse(value)?),
            "compress-threads" => self.compress_threads = number(value)?,
            "compress-long" => self.compress_long = flag(value)?,
            "keep" => self.keep.last = count()?,
            "daily" => self.keep.daily = count()?,
            "weekly" => self.keep.weekly = count()?,
            "monthly" => self.keep.monthly = count()?,
            "yearly" => self.keep.yearly = count()?,
            "keep-for" => self.keep.within = Some(duration(value)?),
            "encrypt-to" => self.encrypt_to.push(secret(value)?.0),
            "password" => self.password = Some(secret(value)?),
            // Paths are fine here, so `file:` is not needed.
            "identity" => self.identity.push(secret(value)?),
            "database" => self.databases.push(value.into()),
            "table" => self.tables.push(value.into()),
            "exclude-table" => self.exclude_tables.push(value.into()),
            "column" => self.columns.push(value.into()),
            "schema-only" => self.schema_only = flag(value)?,
            "data-only" => self.data_only = flag(value)?,
            "globals" => self.globals = flag(value)?,
            "jobs" => self.jobs = number(value)?,
            "timeout" => self.timeout = Some(duration(value)?),
            "retries" => self.place.retries = value.parse().map_err(|_| not_a_number(value))?,
            "temp-dir" => self.temp_dir = Some(value.into()),
            "chunk-size" => self.chunk_size = size(value, 8 << 10, 1 << 20)?,
            "pack-size" => self.pack_size = size(value, 1 << 20, 1 << 30)?,
            "tools" => {
                self.tools = match value {
                    "auto" => Tools::Auto,
                    "system" => Tools::System,
                    "download" => Tools::Download,
                    "build" => Tools::Build,
                    "docker" => Tools::Docker,
                    _ => bail!(
                        Usage,
                        "expected auto, system, download, build or docker, got {value:?}"
                    ),
                }
            }
            "tool-version" => self.tool_version = Some(value.into()),
            "tool-arg" => self.tool_args.push(value.into()),
            "ssh" => self.ssh = Some(value.into()),
            "container" => self.container = Some(value.into()),
            "replace" => self.replace = flag(value)?,
            "dry-run" => self.dry_run = flag(value)?,
            "out" => self.out = Some(value.into()),
            "schema" => self.schema = Some(value.into()),
            "steps" => self.steps = Some(value.into()),
            "orm" => self.orm = Some(value.parse()?),
            "check" => self.check = flag(value)?,
            "max-wait" => {
                let wait = duration(value)?;
                if wait < Duration::from_millis(100) {
                    bail!(Usage, "less than 100ms is too little for anything");
                }
                self.max_wait = wait;
            }
            "give-up" => self.give_up = duration(value)?,
            "finish" => self.finish = flag(value)?,
            "set-aside" => self.set_aside = flag(value)?,
            "s3-access-key" | "s3-secret-key" | "s3-session-token" => {
                let key = secret(value)?;
                self.place.set(name, key.expose())?;
                let keys = &mut self.s3_keys;
                let of = match name {
                    "s3-access-key" => &mut keys.access,
                    "s3-secret-key" => &mut keys.secret,
                    _ => &mut keys.session,
                };
                *of = Some(key);
            }
            "place-token" => self.place.set("token", secret(value)?.expose())?,
            "place-ssh" => self.place.set("ssh", value)?,
            "place-fingerprint" => self.place.set("fingerprint", value)?,
            "s3-endpoint" | "s3-region" | "s3-profile" | "remote-dsync" | "connections"
            | "bwlimit" => self.place.set(name, value)?,
            _ => bail!(Usage, "there is no such setting"),
        }
        Ok(())
    }

    pub(crate) fn compression(&self) -> Compress {
        self.compress.unwrap_or(Compress::Zstd(3))
    }

    /// Finds settings that contradict each other, before anything is done.
    /// Whether the settings of a backup or a dump go together.
    pub(crate) fn agree(&self) -> Result<()> {
        if !self.columns.is_empty() {
            let e = err!(Usage, "a backup has all columns of a table");
            return Err(e.with_hint("column chooses what restore and export take out of it"));
        }
        if self.format.as_deref() == Some("drain") {
            if self.incremental {
                let e = err!(Usage, "backups of the format drain are always full");
                return Err(e.with_hint(
                    "incremental backups look for what is the same in a dump, and here it is compressed already; leave out --format drain for them",
                ));
            }
            match self.compression() {
                Compress::Gzip(_) => bail!(
                    Usage,
                    "the format drain is compressed with zstd, not with gzip"
                ),
                Compress::Zstd(level) if level > 19 => {
                    bail!(
                        Usage,
                        "the format drain has the levels zstd:1 to zstd:19, not {level}"
                    )
                }
                _ => {}
            }
        }
        if self.incremental {
            if let Compress::Gzip(_) = self.compression() {
                bail!(
                    Usage,
                    "incremental backups are compressed with zstd or not at all, not with gzip"
                );
            }
            if self.compress_threads > 1 || self.compress_long {
                bail!(
                    Usage,
                    "compress-threads and compress-long are for full backups"
                );
            }
        }
        if !matches!(self.compression(), Compress::Zstd(_))
            && (self.compress_threads > 1 || self.compress_long)
        {
            bail!(Usage, "compress-threads and compress-long are for zstd");
        }
        if self.password.is_some() && !self.encrypt_to.is_empty() {
            bail!(Usage, "encrypt with a password or to keys, not both");
        }
        if self.schema_only && self.data_only {
            bail!(Usage, "schema-only and data-only leave nothing to store");
        }
        if cfg!(not(feature = "crypto")) && (self.password.is_some() || !self.encrypt_to.is_empty())
        {
            bail!(Usage, "this drain was built without encryption");
        }
        Ok(())
    }
}

/// Resolves `env:NAME` and `file:PATH`.
fn secret(value: &str) -> Result<Secret> {
    let found = if let Some(name) = value.strip_prefix("env:") {
        std::env::var(name).map_err(|_| err!(Usage, "the variable {name} is not set"))?
    } else if let Some(path) = value.strip_prefix("file:") {
        // SQLite's own way to write a path.
        if path.starts_with("//") {
            value.to_string()
        } else {
            std::fs::read_to_string(path).context(path)?
        }
    } else {
        value.to_string()
    };
    let found = found.trim_end_matches(['\r', '\n']);
    if found.is_empty() {
        bail!(Usage, "it is empty");
    }
    Ok(Secret::new(found))
}

fn flag(value: &str) -> Result<bool> {
    match value {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => bail!(Usage, "expected true or false, got {value:?}"),
    }
}

fn not_a_number(value: &str) -> Error {
    err!(Usage, "expected a number, got {value:?}")
}

fn number(value: &str) -> Result<u32> {
    match value.parse() {
        Ok(0) => bail!(Usage, "it has to be at least 1"),
        Ok(n) => Ok(n),
        Err(_) => Err(not_a_number(value)),
    }
}

/// `90s`, `10m`, `12h`, `30d`, `4w`, `1y`.
fn duration(value: &str) -> Result<Duration> {
    if let Some(Ok(n)) = value.strip_suffix("ms").map(str::parse::<u32>)
        && n > 0
    {
        return Ok(Duration::from_millis(u64::from(n)));
    }
    let split = value.len() - value.chars().next_back().map_or(0, char::len_utf8);
    let (n, unit) = value.split_at(split);
    let unit = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        "w" => 7 * 86400,
        "y" => 366 * 86400,
        _ => 0,
    };
    match n.parse::<u32>() {
        Ok(n) if n > 0 && unit > 0 => Ok(Duration::from_secs(u64::from(n) * unit)),
        _ => bail!(
            Usage,
            "expected a time such as 90s, 10m, 12h, 30d, 4w or 1y, got {value:?}"
        ),
    }
}

/// `64K`, `1M`, `1G`.
fn size(value: &str, least: usize, most: usize) -> Result<usize> {
    let upper = value.to_ascii_uppercase();
    let digits = upper.trim_end_matches('B').trim_end_matches('I');
    let (n, shift) = match digits.char_indices().next_back() {
        Some((at, 'K')) => (&digits[..at], 10),
        Some((at, 'M')) => (&digits[..at], 20),
        Some((at, 'G')) => (&digits[..at], 30),
        _ => (digits, 0),
    };
    let n = n
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_mul(1 << shift));
    match n {
        Some(n) if (least..=most).contains(&n) => Ok(n),
        Some(_) => bail!(
            Usage,
            "expected {} KiB to {} KiB, got {value}",
            least >> 10,
            most >> 10
        ),
        None => bail!(Usage, "expected a size such as 64K or 32M, got {value:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_values() {
        let mut s = Settings::default();
        let text = "# nightly\nfrom app.db\nto  s3://b/x\nto /mnt/x\n\nincremental\ncompress zstd:12\n\
                    keep 14\nkeep-for 30d\nchunk-size 128K\npassword  two words \n";
        s.read(text).unwrap();
        assert_eq!(s.to, [Secret::new("s3://b/x"), Secret::new("/mnt/x")]);
        assert!(s.incremental);
        assert_eq!(s.compress, Some(Compress::Zstd(12)));
        assert_eq!(s.keep.last, Some(14));
        assert_eq!(s.keep.within, Some(Duration::from_secs(30 * 86400)));
        assert_eq!(s.chunk_size, 128 << 10);
        assert_eq!(s.password.as_ref().unwrap().expose(), "two words");
        assert!(!format!("{s:?}").contains("two words"));
        s.clear("to");
        assert!(s.to.is_empty());
        let e = s.read("keep 3\nkeep x").unwrap_err();
        assert_eq!(e.to_string(), "line 2: keep: expected a number, got \"x\"");
    }

    #[test]
    fn refuses_values() {
        for (name, value) in [
            ("compress", "zstd:23"),
            ("compress", "gzip:0"),
            ("compress", "none:1"),
            ("compress", "lz4"),
            ("keep", "0"),
            ("keep-for", "30"),
            ("keep-for", ""),
            ("chunk-size", "1K"),
            ("pack-size", "2T"),
            ("incremental", "maybe"),
            ("name", "a/b"),
            ("from", "env:DRAIN_NOT_SET"),
            ("tools", "apt"),
            ("nothing", "1"),
        ] {
            let e = Settings::default().set(name, value).unwrap_err();
            assert_eq!(e.kind(), crate::ErrorKind::Usage, "{name} {value}");
        }
    }

    #[test]
    fn refuses_combinations() {
        for text in [
            "incremental\ncompress gzip",
            "incremental\ncompress-threads 4",
            "compress none\ncompress-long",
            "format drain\nincremental",
            "format drain\ncompress zstd:20",
            "password x\nencrypt-to age1x",
            "schema-only\ndata-only",
        ] {
            let mut s = Settings::default();
            s.read(text).unwrap();
            assert!(s.agree().is_err(), "{text}");
        }
    }

    #[test]
    fn names_are_known() {
        for (name, _) in NAMES {
            let e = Settings::default().set(name, "\0").err();
            assert!(
                !e.is_some_and(|e| e.to_string().contains("no such")),
                "{name}"
            );
        }
    }
}
