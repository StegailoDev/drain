//! The programs of the databases: where they are, which one fits, and what to do if
//! there is none.

#[cfg(feature = "fetch")]
mod build;
#[cfg(feature = "fetch")]
mod deb;
#[cfg(feature = "fetch")]
mod fetch;
#[cfg(feature = "fetch")]
mod sources;

mod run;

pub use run::{Cmd, Talk};

use crate::error::{Result, bail, err};
use crate::event::Ctx;
use crate::settings::{Settings, Tools};
use crate::source::Kind;
use crate::sys;
use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};

/// `8.4.6`. Missing numbers count as zero.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub Vec<u32>);

impl Version {
    /// The first thing in `text` that looks like a version with a dot, or like a
    /// number if there is none.
    pub fn find(text: &str) -> Option<Self> {
        let words = || {
            text.split(|c: char| !c.is_ascii_digit() && c != '.')
                .map(|w| w.trim_matches('.'))
        };
        let word = words()
            .find(|w| w.contains('.'))
            .or_else(|| words().find(|w| !w.is_empty()))?;
        word.split('.')
            .map(|n| n.parse().ok())
            .collect::<Option<_>>()
            .map(Self)
    }

    pub fn part(&self, n: usize) -> u32 {
        self.0.get(n).copied().unwrap_or(0)
    }

    pub fn major(&self) -> u32 {
        self.part(0)
    }

    /// `8.4`
    pub fn series(&self) -> (u32, u32) {
        (self.part(0), self.part(1))
    }

    fn starts_with(&self, other: &Self) -> bool {
        self.0.starts_with(&other.0)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, n) in self.0.iter().enumerate() {
            write!(f, "{}{n}", if i > 0 { "." } else { "" })?;
        }
        Ok(())
    }
}

/// Where programs run.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Home {
    Directory(PathBuf),
    /// A new container of this image for every program.
    Image(String),
    /// One that is running anyway.
    Container(String),
}

/// The programs of one version of a database.
#[derive(Clone, Debug)]
pub struct Toolbox {
    home: Home,
    /// The first of the wanted programs that it has.
    pub program: String,
    pub version: Version,
}

impl fmt::Display for Toolbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.home {
            Home::Directory(dir) => write!(f, "{} in {}", self.version, dir.display()),
            Home::Image(image) => write!(f, "{} in the Docker image {image}", self.version),
            Home::Container(name) => write!(f, "{} in the container {name}", self.version),
        }
    }
}

/// What is needed.
pub struct Wanted<'a> {
    pub kind: Kind,
    /// Names that the same program has had. All others are in the same directory.
    pub programs: &'a [&'a str],
    /// Of the server. Without it, any version will do.
    pub server: Option<Version>,
}

impl Wanted<'_> {
    /// How well a version fits, the lowest is the best. `None` if it does not.
    fn rank(&self, tool: &Version) -> Option<u32> {
        let Some(server) = &self.server else {
            // The newest one.
            return Some(u32::MAX - tool.major() * 1000 - tool.part(1));
        };
        match self.kind {
            // It reads older servers, but refuses newer ones; and what a newer one
            // writes may not be understood by the old server.
            Kind::Postgres => tool.major().checked_sub(server.major()),
            // MySQL 9 cannot log in with the passwords of MySQL 5.7 any more.
            Kind::Mysql if server.major() < 8 && tool.major() > 8 => None,
            Kind::Mysql | Kind::Mariadb => {
                let number = |v: &Version| v.part(0) * 100 + v.part(1);
                number(tool).checked_sub(number(server))
            }
            // The newest ones refuse everything before 4.2.
            Kind::Mongodb if server.series() < (4, 2) && tool.series() >= (100, 10) => None,
            _ => Some(u32::MAX - tool.major() * 1000 - tool.part(1)),
        }
    }

    /// Reads what `--version` prints, unless it is of another database.
    fn read_version(&self, text: &str) -> Option<Version> {
        let line = text.lines().find(|l| !l.trim().is_empty())?;
        let mariadb = line.contains("MariaDB");
        match self.kind {
            Kind::Mysql if mariadb => None,
            Kind::Mariadb if !mariadb => None,
            // mysqldump  Ver 10.13 Distrib 5.7.44, for Linux
            // mariadb-dump from 11.8.3-MariaDB, client 10.19 for debian-linux-gnu
            Kind::Mysql | Kind::Mariadb => {
                let after = ["Distrib ", "from ", "Ver "].iter();
                let found = after.filter_map(|w| line.split_once(w)).next();
                Version::find(found.map_or(line, |(_, rest)| rest))
            }
            _ => Version::find(line),
        }
    }
}

/// Finds programs that fit, or gets them.
pub fn find(wanted: &Wanted, settings: &Settings, ctx: &Ctx) -> Result<Toolbox> {
    if let Some(name) = &settings.container {
        let toolbox = Toolbox {
            home: Home::Container(name.clone()),
            program: String::new(),
            version: Version::default(),
        };
        let Some((program, version)) = ask(&toolbox, wanted, ctx)? else {
            bail!(
                ToolMissing,
                "the container {name} has no {}",
                wanted.programs[0]
            );
        };
        return Ok(Toolbox {
            program,
            version,
            ..toolbox
        });
    }
    let pinned = settings.tool_version.as_deref();
    let pinned = pinned
        .map(|v| Version::find(v).ok_or_else(|| err!(Usage, "tool-version: {v} is no version")))
        .transpose()?;
    let rank = |version: &Version| match &pinned {
        Some(pinned) => version.starts_with(pinned).then_some(0),
        None => wanted.rank(version),
    };
    let mut reasons = Vec::new();
    let all = [Tools::System, Tools::Download, Tools::Build, Tools::Docker];
    for from in all {
        // What was downloaded or built before is found together with the system's.
        let wants = match settings.tools {
            Tools::Auto => true,
            tools => tools == from,
        };
        if !wants {
            continue;
        }
        let found = match from {
            Tools::Docker => docker(wanted, pinned.as_ref(), ctx),
            Tools::System => installed(wanted, &rank, &directories(wanted.kind), ctx),
            from => own(wanted, &rank, pinned.as_ref(), from, ctx),
        };
        match found {
            Ok(toolbox) => {
                ctx.info(format!("using {} {toolbox}", wanted.programs[0]));
                return Ok(toolbox);
            }
            Err(e) if e.kind() == crate::ErrorKind::Cancelled => return Err(e),
            Err(e) => reasons.push(e.to_string()),
        }
    }
    let version = match (&pinned, &wanted.server) {
        (Some(v), _) => format!(" {v}"),
        (None, Some(v)) => format!(" for {} {v}", wanted.kind),
        _ => String::new(),
    };
    let e = err!(
        ToolMissing,
        "there is no {}{version}: {}",
        wanted.programs[0],
        reasons.join("; ")
    );
    Err(e.with_hint(match wanted.kind {
        Kind::Postgres => {
            "install the client programs of PostgreSQL (postgresql-client), or Docker"
        }
        Kind::Mongodb => "install the MongoDB Database Tools, or Docker",
        _ => "install the client programs of the database, or Docker",
    }))
}

/// A program that makes dumps, on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tool {
    /// `postgres`
    pub engine: &'static str,
    /// `pg_dump`
    pub program: String,
    pub version: String,
    pub path: PathBuf,
    /// Whether drain has downloaded or built it.
    pub own: bool,
}

/// All of them.
pub fn all(ctx: &Ctx) -> Result<Vec<Tool>> {
    let kinds: [(Kind, &[&str]); 4] = [
        (Kind::Postgres, &["pg_dump"]),
        (Kind::Mysql, &["mysqldump"]),
        (Kind::Mariadb, &["mariadb-dump", "mysqldump"]),
        (Kind::Mongodb, &["mongodump"]),
    ];
    let own = |kind: Kind| -> Vec<PathBuf> {
        let entries = std::fs::read_dir(store()).into_iter().flatten().flatten();
        let ours = |e: &std::fs::DirEntry| {
            let name = e.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix(kind.as_str());
            rest.is_some_and(|r| r.starts_with("-packaged-") || r.starts_with("-built-"))
        };
        entries.filter(ours).map(|e| e.path().join("bin")).collect()
    };
    let mut found = Vec::new();
    for (kind, programs) in kinds {
        let wanted = Wanted {
            kind,
            programs,
            server: None,
        };
        let mut seen = HashSet::new();
        let system = directories(kind).into_iter().map(|dir| (dir, false));
        for (dir, own) in system.chain(own(kind).into_iter().map(|dir| (dir, true))) {
            let toolbox = Toolbox {
                home: Home::Directory(dir.clone()),
                program: String::new(),
                version: Version::default(),
            };
            if programs.iter().all(|p| program(&dir, p).is_none()) {
                continue;
            }
            let Ok(Some((name, version))) = ask(&toolbox, &wanted, ctx) else {
                continue;
            };
            let path = program(&dir, &name).unwrap_or(dir);
            // Often, one directory leads to another.
            if seen.insert(path.canonicalize().unwrap_or_else(|_| path.clone())) {
                found.push(Tool {
                    engine: kind.as_str(),
                    program: name,
                    version: version.to_string(),
                    path,
                    own,
                });
            }
        }
    }
    Ok(found)
}

/// Downloads programs, or builds them if the settings say so, before they are needed.
/// `name` is `postgres`, or `postgres:16` for one version.
pub fn get(name: &str, settings: &Settings, ctx: &Ctx) -> Result<Tool> {
    let (engine, version) = match name.split_once(':') {
        Some((engine, version)) => (engine, Some(version)),
        None => (name, None),
    };
    let programs: &[&str] = match Kind::from_name(engine) {
        Some(Kind::Postgres) => &["pg_dump"],
        Some(Kind::Mysql) => &["mysqldump"],
        Some(Kind::Mariadb) => &["mariadb-dump"],
        Some(Kind::Mongodb) => &["mongodump"],
        Some(kind) => bail!(Usage, "{kind} needs no programs"),
        None => {
            let e = err!(Usage, "{engine} is no database that needs programs");
            return Err(e.with_hint("postgres, mysql, mariadb or mongodb, as in postgres:16"));
        }
    };
    let Some(kind) = Kind::from_name(engine) else {
        bail!(Usage, "{engine} is no database");
    };
    let pinned = version
        .map(|v| Version::find(v).ok_or_else(|| err!(Usage, "{name} has no version")))
        .transpose()?;
    let wanted = Wanted {
        kind,
        programs,
        server: None,
    };
    let rank = |version: &Version| match &pinned {
        Some(pinned) => version.starts_with(pinned).then_some(0),
        None => wanted.rank(version),
    };
    let from = match settings.tools {
        Tools::Build => Tools::Build,
        _ => Tools::Download,
    };
    let toolbox = own(&wanted, &rank, pinned.as_ref(), from, ctx)?;
    let Home::Directory(dir) = &toolbox.home else {
        bail!(Other, "{name} is not on this computer");
    };
    Ok(Tool {
        engine: kind.as_str(),
        path: program(dir, &toolbox.program).unwrap_or_else(|| dir.clone()),
        program: toolbox.program,
        version: toolbox.version.to_string(),
        own: true,
    })
}

/// The best of those that are in `dirs`.
fn installed(
    wanted: &Wanted,
    rank: &dyn Fn(&Version) -> Option<u32>,
    dirs: &[PathBuf],
    ctx: &Ctx,
) -> Result<Toolbox> {
    let mut best: Option<(u32, Toolbox)> = None;
    let mut unfit = Vec::new();
    for dir in dirs {
        let toolbox = Toolbox {
            home: Home::Directory(dir.clone()),
            program: String::new(),
            version: Version::default(),
        };
        if wanted.programs.iter().all(|p| program(dir, p).is_none()) {
            continue;
        }
        let Ok(Some((program, version))) = ask(&toolbox, wanted, ctx) else {
            continue;
        };
        match rank(&version) {
            Some(rank) if best.as_ref().is_none_or(|(r, _)| rank < *r) => {
                best = Some((
                    rank,
                    Toolbox {
                        program,
                        version,
                        ..toolbox
                    },
                ));
            }
            Some(_) => {}
            None => unfit.push(version.to_string()),
        }
    }
    match best {
        Some((_, toolbox)) => Ok(toolbox),
        None if unfit.is_empty() => bail!(ToolMissing, "none is installed"),
        None => bail!(
            ToolMissing,
            "the installed version {} does not fit",
            unfit.join(", ")
        ),
    }
}

/// Programs that drain has downloaded or built before, or does now.
#[cfg(feature = "fetch")]
fn own(
    wanted: &Wanted,
    rank: &dyn Fn(&Version) -> Option<u32>,
    pinned: Option<&Version>,
    from: Tools,
    ctx: &Ctx,
) -> Result<Toolbox> {
    let store = store();
    let kind = match from {
        Tools::Build => format!("{}-built-", wanted.kind),
        _ => format!("{}-packaged-", wanted.kind),
    };
    let there = || -> Vec<PathBuf> {
        let entries = std::fs::read_dir(&store).into_iter().flatten().flatten();
        let ours = |e: &std::fs::DirEntry| e.file_name().to_string_lossy().starts_with(&kind);
        entries.filter(ours).map(|e| e.path().join("bin")).collect()
    };
    // Not every version of a server has programs of its own. This tells that the best
    // ones for it are there already.
    let server = wanted.server.as_ref().map_or((0, 0), Version::series);
    let settled = store.join(format!("{kind}for-{}.{}", server.0, server.1));
    let usable = installed(wanted, rank, &there(), ctx).ok();
    if let Some(toolbox) = &usable
        && (rank(&toolbox.version) == Some(0) || settled.exists())
    {
        return Ok(toolbox.clone());
    }
    let got = match from {
        Tools::Build => build::build(wanted, pinned, &store, &kind, ctx),
        _ => sources::download(wanted, pinned, &store, &kind, ctx),
    };
    let dir = match (got, usable) {
        (Ok(dir), _) => dir,
        // Perhaps there is no internet. Then the second best will do.
        (Err(e), Some(toolbox)) if e.kind() != crate::ErrorKind::Cancelled => {
            ctx.info(format!("cannot get better programs: {e}"));
            return Ok(toolbox);
        }
        (Err(e), _) => return Err(e),
    };
    let toolbox = installed(wanted, rank, &[dir.join("bin")], ctx)?;
    if pinned.is_none() {
        std::fs::write(settled, "")?;
    }
    Ok(toolbox)
}

#[cfg(not(feature = "fetch"))]
fn own(
    _: &Wanted,
    _: &dyn Fn(&Version) -> Option<u32>,
    _: Option<&Version>,
    _: Tools,
    _: &Ctx,
) -> Result<Toolbox> {
    bail!(ToolMissing, "this drain was built without downloads")
}

fn store() -> PathBuf {
    sys::cache_dir().join("tools")
}

/// The official image of the version of the server.
fn docker(wanted: &Wanted, pinned: Option<&Version>, ctx: &Ctx) -> Result<Toolbox> {
    let version = pinned.or(wanted.server.as_ref());
    let tag = match (wanted.kind, version) {
        (Kind::Postgres, Some(v)) if v.major() < 10 => {
            format!("{}.{}-alpine", v.part(0), v.part(1))
        }
        (Kind::Postgres, Some(v)) => format!("{}-alpine", v.major()),
        (Kind::Postgres, None) => "alpine".into(),
        (_, Some(v)) if v.0.len() > 1 => format!("{}.{}", v.part(0), v.part(1)),
        (_, Some(v)) => v.to_string(),
        (_, None) => "latest".into(),
    };
    let image = match wanted.kind {
        Kind::Mongodb => "mongo",
        kind => kind.as_str(),
    };
    let toolbox = Toolbox {
        home: Home::Image(format!("{image}:{tag}")),
        program: String::new(),
        version: Version::default(),
    };
    let present = run::docker(&["image", "inspect", &format!("{image}:{tag}")], ctx);
    if let Err(e) = present {
        if e.kind() == crate::ErrorKind::ToolMissing {
            return Err(e);
        }
        ctx.info(format!("downloading the Docker image {image}:{tag}"));
        run::docker(&["pull", "-q", &format!("{image}:{tag}")], ctx)?;
    }
    match ask(&toolbox, wanted, ctx)? {
        Some((program, version)) => Ok(Toolbox {
            program,
            version,
            ..toolbox
        }),
        None => bail!(
            ToolMissing,
            "the Docker image {image}:{tag} has no {}",
            wanted.programs[0]
        ),
    }
}

/// The first program that is there, and its version.
fn ask(toolbox: &Toolbox, wanted: &Wanted, ctx: &Ctx) -> Result<Option<(String, Version)>> {
    let mut error = None;
    for name in wanted.programs {
        match Cmd::new(toolbox, name, ctx).arg("--version").output() {
            Ok(text) => {
                let version = wanted.read_version(&text);
                return Ok(version.map(|v| (name.to_string(), v)));
            }
            Err(e) if e.kind() == crate::ErrorKind::Cancelled => return Err(e),
            Err(e) => error = Some(e),
        }
    }
    match (error, &toolbox.home) {
        (Some(e), Home::Container(_)) => Err(e),
        _ => Ok(None),
    }
}

/// The path of a program in a directory, if it is there.
fn program(dir: &Path, name: &str) -> Option<PathBuf> {
    let path = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    path.is_file().then_some(path)
}

/// Where such programs usually are.
fn directories(kind: Kind) -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .collect();
    // For images that bring several versions along, see the Dockerfile.
    let ours = (!cfg!(windows)).then_some("/usr/lib/drain/*/bin");
    // `*` stands for one version.
    let usual: &[&str] = match (kind, cfg!(windows)) {
        (Kind::Postgres, true) => &["C:/Program Files/PostgreSQL/*/bin"],
        (Kind::Postgres, false) => &[
            "/usr/lib/postgresql/*/bin",
            "/usr/pgsql-*/bin",
            "/usr/libexec/postgresql*",
            "/opt/homebrew/opt/postgresql@*/bin",
            "/opt/homebrew/opt/libpq/bin",
            "/usr/local/opt/postgresql@*/bin",
            "/usr/local/opt/libpq/bin",
            "/Applications/Postgres.app/Contents/Versions/*/bin",
        ],
        (Kind::Mysql, true) => &["C:/Program Files/MySQL/*/bin"],
        (Kind::Mariadb, true) => &["C:/Program Files/MariaDB */bin"],
        (Kind::Mongodb, true) => &["C:/Program Files/MongoDB/Tools/*/bin"],
        (Kind::Mysql, false) => &[
            "/usr/local/mysql/bin",
            "/opt/homebrew/opt/mysql*/bin",
            "/usr/local/opt/mysql*/bin",
        ],
        (Kind::Mariadb, false) => &[
            "/opt/homebrew/opt/mariadb*/bin",
            "/usr/local/opt/mariadb*/bin",
        ],
        _ => &[],
    };
    for pattern in usual.iter().copied().chain(ours) {
        let Some((before, after)) = pattern.split_once('*') else {
            dirs.push(pattern.into());
            continue;
        };
        let (parent, start) = before.rsplit_once('/').unwrap_or((before, ""));
        let entries = std::fs::read_dir(parent).into_iter().flatten().flatten();
        let names = entries.map(|e| e.file_name());
        let fits = names.filter(|n| n.to_string_lossy().starts_with(start));
        let after = after.trim_start_matches('/');
        dirs.extend(fits.map(|n| Path::new(parent).join(n).join(after)));
    }
    let mut seen = HashSet::new();
    dirs.retain(|d| seen.insert(d.canonicalize().unwrap_or_else(|_| d.clone())));
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted(kind: Kind, server: &str) -> Wanted<'static> {
        Wanted {
            kind,
            programs: &["x"],
            server: Version::find(server),
        }
    }

    #[test]
    fn versions() {
        let read = |kind, text: &str| wanted(kind, "").read_version(text).map(|v| v.to_string());
        for (kind, text, version) in [
            (
                Kind::Postgres,
                "pg_dump (PostgreSQL) 18.1 (Debian 18.1-1.pgdg13+2)",
                Some("18.1"),
            ),
            (Kind::Postgres, "pg_dump (PostgreSQL) 19beta1", Some("19")),
            (
                Kind::Mysql,
                "mysqldump  Ver 8.0.36 for Linux on x86_64",
                Some("8.0.36"),
            ),
            (
                Kind::Mysql,
                "mysqldump  Ver 10.13 Distrib 5.7.44, for Linux (x86_64)",
                Some("5.7.44"),
            ),
            (
                Kind::Mysql,
                "mysqldump from 11.8.3-MariaDB, client 10.19 for linux",
                None,
            ),
            (
                Kind::Mariadb,
                "mariadb-dump from 11.8.3-MariaDB, client 10.19 for linux",
                Some("11.8.3"),
            ),
            (
                Kind::Mariadb,
                "mysqldump  Ver 10.19 Distrib 10.6.16-MariaDB, for debian",
                Some("10.6.16"),
            ),
            (
                Kind::Mariadb,
                "mysqldump  Ver 8.0.36 for Linux on x86_64",
                None,
            ),
            (
                Kind::Mongodb,
                "mongodump version: 100.13.0\ngit version: x",
                Some("100.13.0"),
            ),
        ] {
            assert_eq!(read(kind, text).as_deref(), version, "{text}");
        }
    }

    #[test]
    fn ranks() {
        let best = |kind, server: &str, tools: &[&str]| {
            let w = wanted(kind, server);
            let ranked = tools
                .iter()
                .filter_map(|t| Some((w.rank(&Version::find(t)?)?, *t)));
            ranked.min().map(|(_, t)| t.to_string())
        };
        let pg = ["18.1", "16.3", "13.2"];
        assert_eq!(best(Kind::Postgres, "14.5", &pg).as_deref(), Some("16.3"));
        assert_eq!(best(Kind::Postgres, "13.9", &pg).as_deref(), Some("13.2"));
        assert_eq!(best(Kind::Postgres, "19.0", &pg), None);
        assert_eq!(best(Kind::Postgres, "9.6", &pg).as_deref(), Some("13.2"));
        let mysql = ["9.5.0", "8.4.1", "8.0.36"];
        assert_eq!(best(Kind::Mysql, "8.4.6", &mysql).as_deref(), Some("8.4.1"));
        assert_eq!(
            best(Kind::Mysql, "5.7.44", &mysql).as_deref(),
            Some("8.0.36")
        );
        assert_eq!(best(Kind::Mysql, "5.7.44", &["9.5.0"]), None);
        assert_eq!(
            best(Kind::Mongodb, "7.0", &["100.9", "100.13"]).as_deref(),
            Some("100.13")
        );
    }
}
