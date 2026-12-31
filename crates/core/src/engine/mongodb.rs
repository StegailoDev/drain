//! MongoDB. Its own programs do everything, even the questions about what is there: an
//! archive begins with a list of all collections, so no login of drain's own is needed.

use super::{Engine, Info, choose, pack, supports};
use crate::ErrorKind;
use crate::catalog::Part;
use crate::codec::broken;
use crate::error::{Result, bail, err};
use crate::event::Ctx;
use crate::settings::Settings;
use crate::source::{Kind, Source, encode};
use crate::sys::{self, TempDir};
use crate::tools::{self, Cmd, Toolbox, Version, Wanted};
use crate::tunnel::Tunnel;
use std::io::{self, Read, Write};

const MAGIC: [u8; 4] = [0x6d, 0xe2, 0x99, 0x81];
const END: [u8; 4] = [0xff; 4];

/// Those that name files.
const FILES: &[&str] = &[
    "tlsCAFile",
    "tlsCertificateKeyFile",
    "sslCertificateAuthorityFile",
    "sslClientCertificateKeyFile",
];

/// The server's own databases. `admin` has the users.
const OWN: &[&str] = &["admin", "config", "local"];

/// Runs a program in a container where drain can leave no file: it takes what is in
/// the variable as its configuration.
const IN_CONTAINER: &str = "f=$(mktemp) && printf %s \"$DRAIN_CONFIG\" >\"$f\" && unset DRAIN_CONFIG \
    && { \"$0\" --config=\"$f\" \"$@\"; code=$?; rm -f \"$f\"; exit $code; }";

pub struct Mongodb {
    source: Source,
    settings: Settings,
    format: &'static str,
    repeatable: bool,
    tunnel: Option<Tunnel>,
    tools: Toolbox,
    temp: TempDir,
    there: Contents,
    ctx: Ctx,
}

impl Mongodb {
    pub fn new(source: &Source, settings: &Settings, repeatable: bool, ctx: &Ctx) -> Result<Self> {
        let format = choose(
            Kind::Mongodb,
            settings.format.as_deref(),
            &["archive", "bson"],
        )?;
        let works = [
            "database",
            "table",
            "exclude-table",
            "globals",
            "jobs",
            "tools",
            "tool-version",
            "tool-arg",
            "ssh",
            "container",
        ];
        supports(Kind::Mongodb, settings, &works)?;
        if source.param(&["sslmode"]).is_some() {
            bail!(
                Usage,
                "MongoDB has no sslmode, but tls=true, tlsCAFile and tlsInsecure"
            );
        }
        if source.hosts.is_empty() {
            bail!(Usage, "the URL names no host");
        }
        if !settings.tables.is_empty() || !settings.exclude_tables.is_empty() {
            if source.database.is_none() && settings.databases.len() != 1 {
                bail!(Usage, "say which database the collections are in");
            }
            if settings.tables.len() > 1 {
                bail!(
                    Usage,
                    "mongodump takes one collection or all but some: use exclude-table"
                );
            }
        }
        let tunnel = match &settings.ssh {
            Some(through) => {
                if source.scheme.ends_with("+srv") || source.hosts.len() > 1 {
                    bail!(Usage, "ssh leads to one host: name it with mongodb://");
                }
                if tls(source) && source.param(&["tlsInsecure", "sslInsecure"]) != Some("true") {
                    bail!(
                        Usage,
                        "through ssh, the name of the host cannot be checked: use tlsInsecure=true"
                    );
                }
                let (host, port) = source.address();
                Some(Tunnel::open(through, &host, port, ctx)?)
            }
            None => None,
        };
        let find = |server| {
            let wanted = Wanted {
                kind: Kind::Mongodb,
                programs: &["mongodump"],
                server,
            };
            tools::find(&wanted, settings, ctx)
        };
        let mut this = Self {
            source: source.clone(),
            settings: settings.clone(),
            format,
            repeatable,
            tunnel,
            tools: find(None)?,
            temp: TempDir::new(settings.temp_dir.as_deref())?,
            there: Contents::default(),
            ctx: ctx.clone(),
        };
        this.there = match this.look() {
            // Only now is it known that the server is that old.
            Err(e) if e.to_string().contains("wire version") => {
                this.tools = find(Some(Version(vec![4, 0])))?;
                this.look()?
            }
            result => result?,
        };
        Ok(this)
    }

    /// What is there, from the beginning of a dump that is stopped then.
    fn look(&self) -> Result<Contents> {
        let mut start = Start::default();
        let mut cmd = self.command("mongodump")?;
        if let Some(db) = &self.source.database {
            cmd = cmd.arg(format!("--db={db}"));
        }
        let result = cmd.arg("--archive").write_to(&mut start);
        match (start.read()?, result) {
            (Some(contents), _) => Ok(contents),
            (None, Err(e)) => Err(e),
            (None, Ok(())) => bail!(ToolFailed, "mongodump has written no archive"),
        }
    }

    /// The URL without a database, as `cmd` has to see it.
    fn url(&self, cmd: &mut Cmd) -> String {
        let s = &self.source;
        let mut url = format!("{}://", s.scheme);
        if let Some(user) = &s.user {
            url += &encode(user);
            if let Some(password) = &s.password {
                url += &format!(":{}", encode(password.expose()));
            }
            url.push('@');
        }
        match &self.tunnel {
            Some(tunnel) => url += &format!("{}:{}", cmd.host("127.0.0.1"), tunnel.port),
            None => {
                let hosts = s.hosts.iter().map(|(host, port)| {
                    let host = cmd.host(host);
                    let host = match host.contains(':') {
                        true => format!("[{host}]"),
                        false => host,
                    };
                    port.map_or(host.clone(), |port| format!("{host}:{port}"))
                });
                url += &hosts.collect::<Vec<_>>().join(",");
            }
        }
        let mut params: Vec<(String, String)> = Vec::new();
        for (key, value) in &s.params {
            let value = match FILES.contains(&key.as_str()) {
                true => cmd.file(value),
                false => value.clone(),
            };
            params.push((key.clone(), value));
        }
        // The database in a URL is also the one that knows the user. With +srv, the
        // name service may tell another.
        if s.user.is_some()
            && s.param(&["authSource", "authMechanism"]).is_none()
            && !s.scheme.ends_with("+srv")
        {
            let db = s.database.as_deref().unwrap_or("admin");
            params.push(("authSource".into(), db.into()));
        }
        if self.tunnel.is_some() {
            params.push(("directConnection".into(), "true".into()));
        }
        for (i, (key, value)) in params.iter().enumerate() {
            url += if i > 0 { "&" } else { "/?" };
            url += &format!("{key}={}", encode(value));
        }
        url
    }

    /// A program that connects to the server. The URL has a password, so it goes into a
    /// file.
    fn command(&self, name: &str) -> Result<Cmd<'_>> {
        let inside = self.settings.container.is_some();
        let mut cmd = Cmd::new(&self.tools, if inside { "sh" } else { name }, &self.ctx);
        let url = self.url(&mut cmd);
        // Strings of JSON are the same in YAML.
        let config = format!("uri: {}\n", serde_json::Value::from(url));
        if let Some(password) = &self.source.password {
            cmd = cmd.hide(&encode(password.expose())).hide(password.expose());
        }
        if inside {
            return Ok(cmd
                .args(["-c", IN_CONTAINER, name])
                .secret("DRAIN_CONFIG", &config));
        }
        let path = self.temp.join("config.yaml");
        sys::private_file(&path)?.write_all(config.as_bytes())?;
        let path = cmd.file(&path.to_string_lossy());
        Ok(cmd.arg(format!("--config={path}")))
    }

    /// Where the collections of a dump go, if not where they came from.
    fn rename<'a>(&self, cmd: Cmd<'a>, from: Option<&str>) -> Cmd<'a> {
        match (from, &self.source.database) {
            (Some(from), Some(to)) if from != to => cmd.args([
                format!("--nsFrom={}.*", pattern(from)),
                format!("--nsTo={}.*", pattern(to)),
            ]),
            _ => cmd,
        }
    }
}

fn tls(source: &Source) -> bool {
    match source.param(&["tls", "ssl"]) {
        Some(value) => value == "true",
        None => source.scheme.ends_with("+srv"),
    }
}

/// A name in the patterns of mongorestore.
fn pattern(name: &str) -> String {
    name.replace('\\', "\\\\")
        .replace('*', "\\*")
        .replace('$', "\\$")
}

/// The list at the beginning of an archive.
#[derive(Debug, Default, PartialEq)]
struct Contents {
    server: String,
    /// Databases and collections.
    collections: Vec<(String, String)>,
}

impl Contents {
    fn databases(&self) -> Vec<&str> {
        let mut all: Vec<&str> = self.collections.iter().map(|(db, _)| db.as_str()).collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    /// `None` if there has to be more of it.
    fn read(archive: &[u8]) -> Result<Option<Self>> {
        if archive.len() >= 4 && archive[..4] != MAGIC {
            bail!(Corrupt, "this is no archive of mongodump");
        }
        let mut rest = archive.get(4..).unwrap_or_default();
        let mut this = Self::default();
        let mut first = true;
        loop {
            let Some(size) = rest.first_chunk::<4>() else {
                return Ok(None);
            };
            if *size == END {
                return Ok(Some(this));
            }
            let size = u32::from_le_bytes(*size) as usize;
            if !(5..=48 << 20).contains(&size) {
                bail!(Corrupt, "the archive of mongodump is damaged");
            }
            let Some(document) = rest.get(..size) else {
                return Ok(None);
            };
            let text = |name| text(document, name).unwrap_or_default().to_string();
            if first {
                this.server = text("server_version");
            } else {
                this.collections.push((text("db"), text("collection")));
            }
            first = false;
            rest = &rest[size..];
        }
    }
}

/// A string in a BSON document whose fields are all simple.
fn text<'a>(document: &'a [u8], name: &str) -> Option<&'a str> {
    let mut rest = document.get(4..)?;
    loop {
        let (kind, after) = rest.split_first()?;
        let end = after.iter().position(|b| *b == 0)?;
        let (key, value) = (&after[..end], &after[end + 1..]);
        let len = u32::from_le_bytes(*value.first_chunk::<4>()?) as usize;
        let size = match kind {
            0x02 => 4 + len,
            0x01 | 0x09 | 0x12 => 8,
            0x08 => 1,
            0x10 => 4,
            0x03 | 0x04 => len,
            _ => return None,
        };
        if *kind == 0x02 && key == name.as_bytes() {
            return std::str::from_utf8(value.get(4..size)?.strip_suffix(b"\0")?).ok();
        }
        rest = value.get(size..)?;
    }
}

/// Takes the beginning of an archive, and no more.
#[derive(Default)]
struct Start(Vec<u8>);

impl Start {
    fn read(&self) -> Result<Option<Contents>> {
        Contents::read(&self.0)
    }
}

impl Write for Start {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.extend_from_slice(data);
        match self.read() {
            Ok(None) => Ok(data.len()),
            _ => Err(io::Error::other("this is enough")),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Engine for Mongodb {
    fn info(&self) -> Result<Info> {
        Ok(Info {
            kind: None,
            version: self.there.server.clone(),
            tls: tls(&self.source).then(|| "TLS".into()),
            size: None,
            tool: Some(format!("mongodump {}", self.tools)),
        })
    }

    fn parts(&self) -> Result<Vec<Part>> {
        let s = &self.settings;
        let ext = match self.format {
            "archive" => "archive",
            _ => "tar",
        };
        let part = |db: Option<&str>| Part::new(db, self.format, ext);
        // This works only with all databases together.
        if s.tool_args.iter().any(|a| a == "--oplog") {
            return Ok(vec![part(None)]);
        }
        let all = self.there.databases();
        let wanted: Vec<&str> = match &self.source.database {
            Some(db) => vec![db],
            None => s.databases.iter().map(String::as_str).collect(),
        };
        if let Some(missing) = wanted.iter().find(|db| !all.contains(db)) {
            bail!(NotFound, "there is no database {missing}, or it is empty");
        }
        let mut parts = Vec::new();
        if s.globals && !wanted.contains(&"admin") {
            parts.push(part(Some("admin")));
        }
        let all = all.into_iter().filter(|db| !OWN.contains(db));
        let chosen = if wanted.is_empty() {
            all.collect()
        } else {
            wanted
        };
        parts.extend(chosen.into_iter().map(|db| part(Some(db))));
        Ok(parts)
    }

    fn dump(&self, part: &Part, out: &mut dyn Write) -> Result<()> {
        let s = &self.settings;
        let mut cmd = self.command("mongodump")?;
        if let Some(db) = &part.database {
            cmd = cmd.arg(format!("--db={db}"));
            if db != "admin" {
                cmd = cmd.args(s.tables.iter().map(|t| format!("--collection={t}")));
                cmd = cmd.args(
                    s.exclude_tables
                        .iter()
                        .map(|t| format!("--excludeCollection={t}")),
                );
            }
        }
        // Several at once are mixed in the archive, in another way every time.
        let jobs = if self.repeatable && part.format == "archive" {
            1
        } else {
            s.jobs
        };
        cmd = cmd
            .arg(format!("--numParallelCollections={jobs}"))
            .args(&s.tool_args);
        if part.format == "archive" {
            return cmd.arg("--archive").write_to(out);
        }
        if s.container.is_some() {
            bail!(
                Usage,
                "bson does not work with container, as its files would stay there"
            );
        }
        let temp = TempDir::new(s.temp_dir.as_deref())?;
        let dir = cmd.file(&temp.path().to_string_lossy());
        cmd.arg(format!("--out={dir}")).output()?;
        pack(temp.path(), out)
    }

    fn occupied(&self, part: &Part) -> Result<Option<String>> {
        let target = self.source.database.as_ref().or(part.database.as_ref());
        if target.is_some_and(|db| db == "admin") {
            // Users are always there.
            return Ok(None);
        }
        let there = self
            .there
            .collections
            .iter()
            .filter(|(db, _)| match target {
                Some(target) => db == target,
                None => !OWN.contains(&db.as_str()),
            });
        let name = target.map_or("the server".into(), |db| format!("the database {db}"));
        Ok(match there.count() {
            0 => None,
            n => Some(format!("{name} has {n} collections already")),
        })
    }

    fn restore(&self, part: &Part, input: &mut dyn Read) -> Result<()> {
        let s = &self.settings;
        let mut cmd = self.command("mongorestore")?.arg("--stopOnError");
        if s.replace {
            cmd = cmd.arg("--drop");
        }
        cmd = cmd.args([
            format!("--numParallelCollections={}", s.jobs),
            format!("--numInsertionWorkersPerCollection={}", s.jobs),
        ]);
        let mut from = part.database.clone();
        let mut start = Start::default();
        let temp;
        if part.format == "archive" {
            let mut buf = vec![0; 64 << 10];
            // Made by somebody else, only the archive itself tells whose it is.
            while from.is_none() && start.read()?.is_none() {
                match input.read(&mut buf).map_err(broken)? {
                    0 => bail!(Corrupt, "the archive ends too early"),
                    n => start.0.extend_from_slice(&buf[..n]),
                }
            }
            if from.is_none()
                && let Some(contents) = start.read()?
            {
                from = only(contents.databases(), self.source.database.as_deref())?;
            }
            cmd = cmd.arg("--archive");
        } else {
            if s.container.is_some() {
                bail!(
                    Usage,
                    "bson does not work with container, as its files are not there"
                );
            }
            temp = TempDir::new(s.temp_dir.as_deref())?;
            tar::Archive::new(&mut *input)
                .unpack(temp.path())
                .map_err(broken)?;
            io::copy(input, &mut io::sink()).map_err(broken)?;
            if from.is_none() {
                let entries = std::fs::read_dir(temp.path())?.flatten();
                let dirs = entries.filter(|e| e.path().is_dir());
                let names: Vec<_> = dirs
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                from = only(
                    names.iter().map(String::as_str).collect(),
                    self.source.database.as_deref(),
                )?;
            }
            let dir = cmd.file(&temp.path().to_string_lossy());
            cmd = cmd.arg(format!("--dir={dir}"));
        }
        if !s.tables.is_empty() {
            let Some(from) = &from else {
                bail!(Usage, "say which database the collections are in");
            };
            cmd = cmd.args(
                s.tables
                    .iter()
                    .map(|t| format!("--nsInclude={}.{}", pattern(from), pattern(t))),
            );
        }
        let cmd = self.rename(cmd, from.as_deref()).args(&s.tool_args);
        cmd.read_from(&mut (&start.0[..]).chain(input))
            .map_err(|e| match e.kind() {
                ErrorKind::ToolFailed if e.to_string().contains("E11000") => {
                    err!(Conflict, "{e}").with_hint("--replace drops the collections before")
                }
                _ => e,
            })
    }
}

/// The database of a dump, if it is to go into a certain one.
fn only(databases: Vec<&str>, target: Option<&str>) -> Result<Option<String>> {
    match (&databases[..], target) {
        ([one], _) => Ok(Some(one.to_string())),
        (several, Some(target)) if several.len() > 1 => bail!(
            Usage,
            "the dump has {} databases, which cannot all go into {target}",
            several.len()
        ),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(fields: &[(&str, &str)]) -> Vec<u8> {
        let mut body = b"\x10n\0\x04\0\0\0".to_vec();
        for (key, value) in fields {
            body.push(2);
            body.extend([key.as_bytes(), b"\0"].concat());
            body.extend((value.len() as u32 + 1).to_le_bytes());
            body.extend([value.as_bytes(), b"\0"].concat());
        }
        body.push(0);
        [&(body.len() as u32 + 4).to_le_bytes()[..], &body].concat()
    }

    #[test]
    fn contents() {
        let mut archive = MAGIC.to_vec();
        archive.extend(document(&[("version", "0.1"), ("server_version", "8.0.4")]));
        archive.extend(document(&[("db", "shop"), ("collection", "items")]));
        archive.extend(document(&[("db", "shop"), ("collection", "orders")]));
        for n in 0..archive.len() {
            assert_eq!(Contents::read(&archive[..n]).unwrap(), None);
        }
        archive.extend(END);
        let found = Contents::read(&archive).unwrap().unwrap();
        assert_eq!(found.server, "8.0.4");
        assert_eq!(found.databases(), ["shop"]);
        assert_eq!(found.collections.len(), 2);
        assert!(Contents::read(b"PGDMP").is_err());
        assert_eq!(pattern("a*b$"), "a\\*b\\$");
    }
}
