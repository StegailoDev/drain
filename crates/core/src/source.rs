//! Where a database is: URLs, and paths of SQLite files.

use crate::error::{Result, bail, err};
use crate::settings::Secret;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Postgres,
    Mysql,
    Mariadb,
    Mongodb,
    Redis,
    Valkey,
    Sqlite,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Mysql => "mysql",
            Self::Mariadb => "mariadb",
            Self::Mongodb => "mongodb",
            Self::Redis => "redis",
            Self::Valkey => "valkey",
            Self::Sqlite => "sqlite",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "postgres" | "postgresql" => Self::Postgres,
            "mysql" => Self::Mysql,
            "mariadb" => Self::Mariadb,
            "mongodb" | "mongo" => Self::Mongodb,
            "redis" | "rediss" => Self::Redis,
            "valkey" | "valkeys" => Self::Valkey,
            "sqlite" | "sqlite3" => Self::Sqlite,
            _ => return None,
        })
    }

    pub(crate) fn default_port(self) -> u16 {
        match self {
            Self::Postgres => 5432,
            Self::Mysql | Self::Mariadb => 3306,
            Self::Mongodb => 27017,
            Self::Redis | Self::Valkey => 6379,
            Self::Sqlite => 0,
        }
    }

    /// Backups of one can be restored into the other.
    pub(crate) fn fits(self, other: Self) -> bool {
        let family = |kind| match kind {
            Self::Mariadb => Self::Mysql,
            Self::Valkey => Self::Redis,
            kind => kind,
        };
        family(self) == family(other)
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How a connection is protected, in the words of PostgreSQL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TlsMode {
    Disable,
    Prefer,
    Require,
    VerifyCa,
    VerifyFull,
}

#[derive(Clone, Debug, Default)]
pub struct Tls {
    pub mode: Option<TlsMode>,
    pub ca: Option<String>,
    pub cert: Option<String>,
    pub key: Option<String>,
}

/// A database, as its URL describes it.
#[derive(Clone, Debug)]
pub struct Source {
    pub kind: Kind,
    /// `rediss`, `mongodb+srv`.
    pub scheme: String,
    pub user: Option<String>,
    pub password: Option<Secret>,
    /// Without square brackets around IPv6 addresses. Empty for sockets.
    pub hosts: Vec<(String, Option<u16>)>,
    pub database: Option<String>,
    pub params: Vec<(String, String)>,
    /// Of an SQLite file.
    pub path: PathBuf,
}

impl Source {
    /// `None` if this is no URL of a database and no SQLite file.
    pub fn parse(text: &str) -> Result<Option<Self>> {
        let Some((scheme, rest)) = text.split_once(':') else {
            return Ok(sqlite_file(Path::new(text)).then(|| Self::sqlite(text.into())));
        };
        let scheme = scheme.to_ascii_lowercase();
        if scheme == "file" && rest.starts_with("//") {
            return Ok(Some(Self::sqlite(rest.trim_start_matches("//").into())));
        }
        // Libraries write the driver behind it: `postgresql+psycopg`.
        let Some(kind) = Kind::from_name(scheme.split('+').next().unwrap_or_default()) else {
            return Ok(sqlite_file(Path::new(text)).then(|| Self::sqlite(text.into())));
        };
        if kind == Kind::Sqlite {
            // sqlite:app.db, sqlite://app.db and sqlite:///srv/app.db; on Windows
            // also sqlite:///C:/app.db.
            let path = rest.strip_prefix("//").unwrap_or(rest);
            let path = path.split('?').next().unwrap_or_default();
            let path = decode(path)?;
            let drive = path
                .strip_prefix('/')
                .filter(|p| p.as_bytes().get(1) == Some(&b':'));
            let path = drive.unwrap_or(&path);
            if path.is_empty() || path == ":memory:" {
                bail!(Usage, "{text} names no file");
            }
            return Ok(Some(Self::sqlite(path.into())));
        }
        let rest = rest
            .strip_prefix("//")
            .ok_or_else(|| err!(Usage, "a URL starts with {scheme}://"))?;
        let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
        // Passwords may contain a slash, and `@`.
        let (login, rest) = match rest.rsplit_once('@') {
            Some((login, rest)) => (Some(login), rest),
            None => (None, rest),
        };
        let (hosts, database) = rest.split_once('/').unwrap_or((rest, ""));
        let (user, password) = match login.map(|l| l.split_once(':').unwrap_or((l, ""))) {
            Some((user, password)) => (filled(decode(user)?), filled(decode(password)?)),
            None => (None, None),
        };
        let mut params = Vec::new();
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            params.push((decode(key)?, decode(value)?));
        }
        let hosts = hosts
            .split(',')
            .filter(|h| !h.is_empty())
            .map(host)
            .collect::<Result<_>>()?;
        Ok(Some(Self {
            kind,
            scheme,
            user,
            password: password.map(Secret::new),
            hosts,
            database: filled(decode(database)?),
            params,
            path: PathBuf::new(),
        }))
    }

    pub fn sqlite(path: PathBuf) -> Self {
        // The same wherever drain is started.
        let path = std::path::absolute(&path).unwrap_or(path);
        Self {
            kind: Kind::Sqlite,
            scheme: "sqlite".into(),
            user: None,
            password: None,
            hosts: Vec::new(),
            database: None,
            params: Vec::new(),
            path,
        }
    }

    pub fn param(&self, names: &[&str]) -> Option<&str> {
        let found = self
            .params
            .iter()
            .find(|(key, _)| names.contains(&key.as_str()));
        found.map(|(_, value)| value.as_str())
    }

    /// The first host and its port, or the default ones.
    pub fn address(&self) -> (String, u16) {
        let default = self.kind.default_port();
        match self.hosts.first() {
            Some((host, port)) => (host.clone(), port.unwrap_or(default)),
            None => ("localhost".into(), default),
        }
    }

    /// The path of a socket, if the URL names one.
    pub fn socket(&self) -> Option<&str> {
        self.param(&["socket", "unix_socket", "unix-socket"])
    }

    pub fn tls(&self) -> Result<Tls> {
        let mode = match self.param(&["sslmode", "ssl-mode", "ssl_mode"]) {
            Some(mode) => Some(match mode.to_ascii_lowercase().replace('_', "-").as_str() {
                "disable" | "disabled" => TlsMode::Disable,
                "allow" | "prefer" | "preferred" => TlsMode::Prefer,
                "require" | "required" => TlsMode::Require,
                "verify-ca" => TlsMode::VerifyCa,
                "verify-full" | "verify-identity" => TlsMode::VerifyFull,
                _ => bail!(
                    Usage,
                    "sslmode is disable, prefer, require, verify-ca or verify-full, not {mode}"
                ),
            }),
            None => match self.param(&["ssl", "tls"]) {
                Some("true" | "1") => Some(TlsMode::Require),
                Some("false" | "0") => Some(TlsMode::Disable),
                _ => None,
            },
        };
        let path = |names: &[&str]| self.param(names).map(str::to_string);
        Ok(Tls {
            mode,
            ca: path(&["sslrootcert", "ssl-ca", "ssl_ca", "tlsCAFile"]),
            cert: path(&["sslcert", "ssl-cert", "ssl_cert"]),
            key: path(&["sslkey", "ssl-key", "ssl_key"]),
        })
    }

    /// What its backups are called.
    pub fn default_name(&self) -> String {
        let name = match (&self.database, self.kind) {
            (_, Kind::Sqlite) => {
                let stem = self.path.file_stem().unwrap_or_default();
                stem.to_string_lossy().into_owned()
            }
            // Numbers there.
            (Some(db), Kind::Redis | Kind::Valkey) if db != "0" => format!("{}-{db}", self.kind),
            (Some(db), kind) if !matches!(kind, Kind::Redis | Kind::Valkey) => db.clone(),
            _ => self.kind.to_string(),
        };
        let safe = |c: char| {
            if crate::catalog::valid_char(c) {
                c
            } else {
                '_'
            }
        };
        let name: String = name.chars().map(safe).collect();
        match name.trim_start_matches(['.', '-']) {
            "" => self.kind.to_string(),
            name => name.to_string(),
        }
    }
}

/// Without the password and the options.
impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.kind == Kind::Sqlite {
            return write!(f, "{}", self.path.display());
        }
        write!(f, "{}://", self.scheme)?;
        if let Some(user) = &self.user {
            write!(f, "{user}@")?;
        }
        for (i, (host, port)) in self.hosts.iter().enumerate() {
            let comma = if i > 0 { "," } else { "" };
            match host.contains(':') {
                true => write!(f, "{comma}[{host}]")?,
                false => write!(f, "{comma}{host}")?,
            }
            if let Some(port) = port {
                write!(f, ":{port}")?;
            }
        }
        write!(f, "/{}", self.database.as_deref().unwrap_or_default())
    }
}

fn filled(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

fn host(text: &str) -> Result<(String, Option<u16>)> {
    let bad = || err!(Usage, "{text} is no HOST:PORT");
    let (host, port) = match text.strip_prefix('[') {
        Some(rest) => {
            let (host, port) = rest.split_once(']').ok_or_else(bad)?;
            (host, port.strip_prefix(':'))
        }
        None => match text.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        },
    };
    let port = port.map(str::parse).transpose().map_err(|_| bad())?;
    Ok((decode(host)?, port))
}

/// Resolves `%40` and the like.
fn decode(text: &str) -> Result<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let code = (bytes[i] == b'%')
            .then(|| text.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(code.unwrap_or(bytes[i]));
        i += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).map_err(|_| err!(Usage, "the URL is not valid UTF-8"))
}

/// For URLs that other programs read.
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out += &format!("%{b:02X}"),
        }
    }
    out
}

/// An existing SQLite database, or a path that says it is one.
fn sqlite_file(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0; 16];
    if let Ok(mut file) = std::fs::File::open(path)
        && file.read_exact(&mut head).is_ok()
    {
        return &head == b"SQLite format 3\0";
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    matches!(ext, "db" | "sqlite" | "sqlite3" | "db3")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(url: &str) -> Source {
        Source::parse(url).unwrap().unwrap()
    }

    #[test]
    fn reads_urls() {
        let s = parse(
            "postgresql+psycopg://app:p%40s/s@w:rd@[::1]:5433,db2/shop?sslmode=verify-full&sslrootcert=/ca%20x",
        );
        assert_eq!(s.kind, Kind::Postgres);
        assert_eq!(s.user.as_deref(), Some("app"));
        assert_eq!(s.password.as_ref().unwrap().expose(), "p@s/s@w:rd");
        assert_eq!(s.hosts, [("::1".into(), Some(5433)), ("db2".into(), None)]);
        assert_eq!(s.database.as_deref(), Some("shop"));
        let tls = s.tls().unwrap();
        assert_eq!(tls.mode, Some(TlsMode::VerifyFull));
        assert_eq!(tls.ca.as_deref(), Some("/ca x"));
        assert_eq!(
            s.to_string(),
            "postgresql+psycopg://app@[::1]:5433,db2/shop"
        );
        assert_eq!(s.default_name(), "shop");

        let s = parse("mysql://root@/?socket=/run/mysqld.sock&ssl-mode=VERIFY_IDENTITY");
        assert!(s.hosts.is_empty() && s.database.is_none());
        assert_eq!(s.socket(), Some("/run/mysqld.sock"));
        assert_eq!(s.tls().unwrap().mode, Some(TlsMode::VerifyFull));
        assert_eq!(s.default_name(), "mysql");

        assert_eq!(parse("redis://h/0").default_name(), "redis");
        assert_eq!(parse("rediss://h/3").default_name(), "redis-3");
        assert_eq!(parse("mongodb+srv://h/a b").default_name(), "a_b");
        assert_eq!(parse("redis://h").address(), ("h".into(), 6379));
    }

    #[test]
    fn reads_paths() {
        for (text, path) in [
            ("sqlite:app.db", "app.db"),
            ("sqlite://data/app.db", "data/app.db"),
            ("sqlite:///srv/app.db?mode=ro", "/srv/app.db"),
            ("sqlite:///C:/srv/app.db", "C:/srv/app.db"),
            ("my.app.sqlite", "my.app.sqlite"),
        ] {
            assert_eq!(
                parse(text).path,
                std::path::absolute(path).unwrap(),
                "{text}"
            );
        }
        assert_eq!(parse("my.app.sqlite").default_name(), "my.app");
        assert!(Source::parse("shop.dump").unwrap().is_none());
        assert!(Source::parse("s3://bucket/x").unwrap().is_none());
        assert!(Source::parse("sqlite:").is_err());
        assert!(Source::parse("postgres:x").is_err());
        assert!(Source::parse("postgres://h:port/x").is_err());
    }
}
