//! MySQL and MariaDB. Their programs have the same names but not the same options, and
//! are only made for servers of their own kind.

use super::{Engine, Info, choose, supports};
use crate::catalog::Part;
use crate::codec::broken;
use crate::error::{Result, bail, err};
use crate::event::Ctx;
use crate::net::Stream;
use crate::settings::Settings;
use crate::source::{Kind, Source, Tls, TlsMode};
use crate::tools::{self, Cmd, Toolbox, Version, Wanted};
use crate::tunnel::Tunnel;
use std::io::{Read, Write};

const SYSTEM: &str = "('mysql','information_schema','performance_schema','sys')";

pub struct Mysql {
    kind: Kind,
    server: Version,
    source: Source,
    tls: Tls,
    settings: Settings,
    tunnel: Option<Tunnel>,
    tools: Toolbox,
    ctx: Ctx,
}

impl Mysql {
    pub fn new(source: &Source, settings: &Settings, ctx: &Ctx) -> Result<Self> {
        choose(source.kind, settings.format.as_deref(), &["sql"])?;
        let works = [
            "database",
            "table",
            "exclude-table",
            "schema-only",
            "data-only",
            "tools",
            "tool-version",
            "tool-arg",
            "ssh",
            "container",
        ];
        supports(source.kind, settings, &works)?;
        if source.hosts.len() > 1 {
            bail!(Usage, "{} takes one host, not several", source.kind);
        }
        let tls = source.tls()?;
        let (host, port) = source.address();
        let tunnel = match &settings.ssh {
            Some(_) if tls.mode == Some(TlsMode::VerifyFull) => {
                bail!(
                    Usage,
                    "through ssh, the name of the host cannot be checked: use sslmode=verify-ca"
                )
            }
            Some(through) => Some(Tunnel::open(through, &host, port, ctx)?),
            None => None,
        };
        let find = |kind, server: Option<Version>| {
            let programs: &[&str] = match kind {
                Kind::Mariadb => &["mariadb-dump", "mysqldump"],
                _ => &["mysqldump"],
            };
            tools::find(
                &Wanted {
                    kind,
                    programs,
                    server,
                },
                settings,
                ctx,
            )
        };
        // In a container, the server may only be reachable from there.
        let (kind, server, tools) = if settings.container.is_some() {
            match find(Kind::Mariadb, None) {
                Ok(tools) => (Kind::Mariadb, tools.version.clone(), tools),
                Err(_) => {
                    let tools = find(Kind::Mysql, None)?;
                    (Kind::Mysql, tools.version.clone(), tools)
                }
            }
        } else {
            let stream = match (&tunnel, source.socket()) {
                (Some(tunnel), _) => Stream::tcp("127.0.0.1", tunnel.port, ctx)?,
                (None, Some(path)) => Stream::unix(path, ctx)?,
                _ => Stream::tcp(&host, port, ctx)?,
            };
            let (kind, server) = greeting(stream)?;
            let tools = find(kind, Some(server.clone()))?;
            (kind, server, tools)
        };
        let this = Self {
            kind,
            server,
            source: source.clone(),
            tls,
            settings: settings.clone(),
            tunnel,
            tools,
            ctx: ctx.clone(),
        };
        if this.tls.mode >= Some(TlsMode::Require) && this.cipher()?.is_none() {
            // Old clients of MariaDB go on without.
            bail!(
                Connection,
                "the connection is not encrypted, although sslmode asks for it"
            );
        }
        Ok(this)
    }

    /// `client` is `mysql` or `mysqldump`, which are called otherwise in MariaDB.
    fn command(&self, client: &str) -> Cmd<'_> {
        let new = self.tools.program.starts_with("mariadb");
        let name = match client {
            "mysql" if new => "mariadb",
            "mysql" => "mysql",
            _ => &self.tools.program,
        };
        let mut cmd = Cmd::new(&self.tools, name, &self.ctx);
        // What is in the files of the user would be stronger than this password.
        if let Some(password) = &self.source.password {
            cmd = cmd
                .arg("--no-defaults")
                .secret("MYSQL_PWD", password.expose());
        }
        if let Some(user) = &self.source.user {
            cmd = cmd.arg(format!("--user={user}"));
        }
        cmd = match (&self.tunnel, self.source.socket()) {
            (None, Some(path)) => {
                let path = cmd.file(path);
                cmd.arg(format!("--socket={path}"))
            }
            (tunnel, _) => {
                let (host, port) = match tunnel {
                    Some(tunnel) => ("127.0.0.1".into(), tunnel.port),
                    None => self.source.address(),
                };
                let host = cmd.host(&host);
                // Otherwise, `localhost` is a socket.
                cmd.args([
                    format!("--host={host}"),
                    format!("--port={port}"),
                    "--protocol=TCP".into(),
                ])
            }
        };
        self.tls_options(cmd)
            .args(["--default-character-set=utf8mb4", "--max-allowed-packet=1G"])
    }

    fn tls_options<'a>(&self, mut cmd: Cmd<'a>) -> Cmd<'a> {
        use TlsMode::*;
        let mode = self.tls.mode.unwrap_or(Prefer);
        let options: &[&str] = match (self.kind, mode) {
            // Newer clients check the certificate unless they are told not to.
            (Kind::Mariadb, Disable) => &["--skip-ssl"],
            (Kind::Mariadb, Prefer) if self.tools.version.series() < (11, 4) => &[],
            (Kind::Mariadb, Prefer) => &["--skip-ssl-verify-server-cert"],
            (Kind::Mariadb, Require) => &["--ssl", "--skip-ssl-verify-server-cert"],
            // There is nothing between that and nothing.
            (Kind::Mariadb, _) => &["--ssl", "--ssl-verify-server-cert"],
            (_, Disable) => &["--ssl-mode=DISABLED"],
            (_, Prefer) => &["--ssl-mode=PREFERRED"],
            (_, Require) => &["--ssl-mode=REQUIRED"],
            (_, VerifyCa) => &["--ssl-mode=VERIFY_CA"],
            (_, VerifyFull) => &["--ssl-mode=VERIFY_IDENTITY"],
        };
        cmd = cmd.args(options.iter().copied());
        if self.kind == Kind::Mysql && mode <= Prefer && self.tools.version.major() >= 8 {
            // Without TLS, the password is encrypted with a key that has to be asked for.
            cmd = cmd.arg("--get-server-public-key");
        }
        for (option, path) in [
            ("ca", &self.tls.ca),
            ("cert", &self.tls.cert),
            ("key", &self.tls.key),
        ] {
            if let Some(path) = path {
                let path = cmd.file(path);
                cmd = cmd.arg(format!("--ssl-{option}={path}"));
            }
        }
        cmd
    }

    fn query(&self, sql: &str) -> Result<String> {
        let cmd =
            self.command("mysql")
                .args(["--batch", "--raw", "--skip-column-names", "-e", sql]);
        Ok(cmd.output()?.trim_end().to_string())
    }

    fn cipher(&self) -> Result<Option<String>> {
        let row = |name| -> Result<String> {
            let row = self.query(&format!("SHOW SESSION STATUS LIKE '{name}'"))?;
            Ok(row
                .split_once('\t')
                .map_or(String::new(), |(_, value)| value.into()))
        };
        let cipher = row("Ssl_cipher")?;
        Ok(match cipher.is_empty() {
            true => None,
            false => Some(format!("{}, {cipher}", row("Ssl_version")?)),
        })
    }

    fn target<'a>(&'a self, part: &'a Part) -> Result<&'a str> {
        let own = self.source.database.as_deref();
        own.or(part.database.as_deref())
            .ok_or_else(|| err!(Usage, "say which database: add its name to the URL"))
    }
}

/// The server says who it is before anybody logs in.
fn greeting(mut stream: Stream) -> Result<(Kind, Version)> {
    let mut head = [0; 5];
    let read = |e: std::io::Error| {
        crate::Error::from(e)
            .context("no answer of MySQL")
            .of(crate::ErrorKind::Connection)
    };
    stream.read_exact(&mut head).map_err(read)?;
    let len = usize::from(head[0]) | usize::from(head[1]) << 8;
    let mut rest = vec![0; len.clamp(1, 4096) - 1];
    stream.read_exact(&mut rest).map_err(read)?;
    match head[4] {
        10 => {}
        // Too many connections, or this host is blocked.
        0xff => bail!(
            Connection,
            "{}",
            String::from_utf8_lossy(rest.get(2..).unwrap_or_default())
        ),
        _ => bail!(Connection, "this is no server of MySQL or MariaDB"),
    }
    let text = rest.split(|b| *b == 0).next().unwrap_or_default();
    read_version(&String::from_utf8_lossy(text))
}

fn read_version(text: &str) -> Result<(Kind, Version)> {
    let kind = match text.contains("MariaDB") {
        true => Kind::Mariadb,
        false => Kind::Mysql,
    };
    // Old replicas of MySQL want to see that number.
    let version = text.strip_prefix("5.5.5-").unwrap_or(text);
    let version = Version::find(version.split('-').next().unwrap_or_default())
        .ok_or_else(|| err!(Incompatible, "the server has the version {text:?}"))?;
    Ok((kind, version))
}

fn name(text: &str) -> String {
    format!("`{}`", text.replace('`', "``"))
}

fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "''"))
}

impl Engine for Mysql {
    fn info(&self) -> Result<Info> {
        let of = match &self.source.database {
            Some(db) => format!("= {}", literal(db)),
            None => format!("NOT IN {SYSTEM}"),
        };
        let size = format!(
            "SELECT CAST(COALESCE(SUM(data_length+index_length),0) AS UNSIGNED) \
             FROM information_schema.tables WHERE table_schema {of}"
        );
        // Without a login, this fails, and not only when the dump begins.
        let size = self.query(&size)?;
        Ok(Info {
            kind: Some(self.kind),
            version: self.server.to_string(),
            tls: self.cipher()?,
            size: size.parse().ok(),
            tool: Some(format!("{} {}", self.tools.program, self.tools)),
        })
    }

    fn parts(&self) -> Result<Vec<Part>> {
        let all = self.query(&format!(
            "SELECT schema_name FROM information_schema.schemata WHERE schema_name NOT IN {SYSTEM} ORDER BY 1"
        ))?;
        let all: Vec<&str> = all.lines().collect();
        let wanted: Vec<&str> = match &self.source.database {
            Some(db) => vec![db],
            None => self.settings.databases.iter().map(String::as_str).collect(),
        };
        let there = |db: &str| all.iter().any(|d| d.eq_ignore_ascii_case(db));
        if let Some(missing) = wanted.iter().find(|db| !there(db)) {
            bail!(
                NotFound,
                "there is no database {missing}, or the user may not see it"
            );
        }
        let chosen = if wanted.is_empty() { all } else { wanted };
        Ok(chosen
            .iter()
            .map(|db| Part::new(Some(db), "sql", "sql"))
            .collect())
    }

    fn dump(&self, part: &Part, out: &mut dyn Write) -> Result<()> {
        let s = &self.settings;
        let database = part.database.as_deref().unwrap_or_default();
        let mut cmd = self.command("mysqldump").args([
            // As of one moment, without locks.
            "--single-transaction",
            "--quick",
            "--hex-blob",
            "--no-tablespaces",
            "--skip-dump-date",
        ]);
        if self.kind == Kind::Mysql {
            // Restoring must not change the replication of the other server.
            cmd = cmd.arg("--set-gtid-purged=OFF");
            if self.tools.version.major() >= 8 && self.server.major() < 8 {
                cmd = cmd.arg("--column-statistics=0");
            }
        }
        if s.data_only {
            cmd = cmd.args(["--no-create-info", "--skip-triggers"]);
        } else if s.tables.is_empty() {
            cmd = cmd.arg("--routines");
            // The dump would fail for users without the right to see them.
            match self.query(&format!("SHOW EVENTS FROM {}", name(database))) {
                Ok(_) => cmd = cmd.arg("--events"),
                Err(e) if e.to_string().contains("1044") => {
                    self.ctx.warn(format!(
                        "{database}: the user may not see events, so they are left out"
                    ));
                }
                Err(e) => return Err(e),
            }
        }
        if s.schema_only {
            cmd = cmd.arg("--no-data");
        }
        let ignored = s.exclude_tables.iter();
        cmd = cmd.args(ignored.map(|t| format!("--ignore-table={database}.{t}")));
        cmd = cmd
            .args(&s.tool_args)
            .arg("--")
            .arg(database)
            .args(&s.tables);
        if !s.data_only && s.tables.is_empty() {
            // The dump of a single database does not tell this.
            let row = self.query(&format!(
                "SELECT CONCAT('ALTER DATABASE CHARACTER SET ', default_character_set_name, ' COLLATE ', \
                 default_collation_name, ';') FROM information_schema.schemata WHERE schema_name={}",
                literal(database)
            ))?;
            writeln!(out, "{row}")?;
        }
        cmd.write_to(out)
    }

    fn occupied(&self, part: &Part) -> Result<Option<String>> {
        if self.settings.data_only {
            return Ok(None);
        }
        let database = self.target(part)?;
        let n = self.query(&format!(
            "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema={}",
            literal(database)
        ))?;
        Ok((n != "0").then(|| format!("the database {database} has {n} tables already")))
    }

    fn restore(&self, part: &Part, input: &mut dyn Read) -> Result<()> {
        let database = self.target(part)?;
        let wipes = self.settings.replace && !self.settings.data_only;
        let quoted = name(database);
        let drop = if wipes {
            format!("DROP DATABASE IF EXISTS {quoted}; ")
        } else {
            String::new()
        };
        self.query(&format!("{drop}CREATE DATABASE IF NOT EXISTS {quoted}"))?;
        let mut cmd = self.command("mysql").arg("--batch");
        if self.kind == Kind::Mysql {
            // Dumps change the delimiter around triggers.
            cmd = cmd.arg("--binary-mode=0");
        }
        let cmd = cmd.args(&self.settings.tool_args).arg("--").arg(database);
        let start = without_sandbox(input, self.kind)?;
        cmd.read_from(&mut (&start[..]).chain(input))
    }
}

/// Dumps of MariaDB begin with a command that the client of MySQL does not know.
/// Returns the beginning of the dump.
fn without_sandbox(input: &mut dyn Read, client: Kind) -> Result<Vec<u8>> {
    let mut start = Vec::new();
    input.take(4096).read_to_end(&mut start).map_err(broken)?;
    let command = b"999999\\- enable the sandbox mode";
    if client == Kind::Mysql
        && let Some(at) = start.windows(command.len()).position(|w| w == command)
    {
        let from = start[..at]
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |n| n + 1);
        let to = start[at..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(start.len(), |n| at + n + 1);
        start.drain(from..to);
    }
    Ok(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        for (text, kind, version) in [
            ("8.4.6", Kind::Mysql, "8.4.6"),
            ("5.7.44-log", Kind::Mysql, "5.7.44"),
            ("8.0.36-28.1", Kind::Mysql, "8.0.36"),
            (
                "5.5.5-10.6.16-MariaDB-1:10.6.16+maria~deb11",
                Kind::Mariadb,
                "10.6.16",
            ),
            ("11.8.3-MariaDB-ubu2404", Kind::Mariadb, "11.8.3"),
        ] {
            let (k, v) = read_version(text).unwrap();
            assert_eq!((k, v.to_string().as_str()), (kind, version));
        }
        assert!(read_version("x").is_err());
    }

    #[test]
    fn sandbox() {
        let dump = b"ALTER DATABASE x;\n/*M!999999\\- enable the sandbox mode */ \n-- MariaDB\n";
        let read =
            |kind| String::from_utf8(without_sandbox(&mut &dump[..], kind).unwrap()).unwrap();
        assert_eq!(read(Kind::Mysql), "ALTER DATABASE x;\n-- MariaDB\n");
        assert_eq!(read(Kind::Mariadb).as_bytes(), dump);
    }
}
