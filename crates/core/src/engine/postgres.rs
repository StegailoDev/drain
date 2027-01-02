//! PostgreSQL. The URL goes to its own programs almost as it is, so everything that
//! libpq can do works: all kinds of TLS, several hosts, sockets, services, GSS.

mod follow;
mod load;
mod log;
mod online;
mod schema;
mod take;

use super::{Engine, Found, Info, choose, pack, supports};
use crate::ErrorKind;
use crate::archive::Archive;
use crate::catalog::Part;
use crate::codec::broken;
use crate::error::{Context, Result, bail, err};
use crate::event::Ctx;
use crate::migrate::Online;
use crate::settings::Settings;
use crate::source::{Kind, Source, encode};
use crate::sys::{self, TempDir};
use crate::tools::{self, Cmd, Toolbox, Version, Wanted};
use crate::tunnel::Tunnel;
use std::io::{Read, Write};
use std::sync::OnceLock;

/// Parameters that libpq takes from a URL. Libraries have others, on which it fails.
const PARAMS: &[&str] = &[
    "application_name",
    "channel_binding",
    "client_encoding",
    "connect_timeout",
    "gssdelegation",
    "gssencmode",
    "gsslib",
    "host",
    "hostaddr",
    "keepalives",
    "keepalives_count",
    "keepalives_idle",
    "keepalives_interval",
    "krbsrvname",
    "load_balance_hosts",
    "max_protocol_version",
    "min_protocol_version",
    "options",
    "passfile",
    "port",
    "require_auth",
    "requirepeer",
    "service",
    "servicefile",
    "ssl_max_protocol_version",
    "ssl_min_protocol_version",
    "sslcert",
    "sslcertmode",
    "sslcompression",
    "sslcrl",
    "sslcrldir",
    "sslkey",
    "sslmode",
    "sslnegotiation",
    "sslrootcert",
    "sslsni",
    "target_session_attrs",
    "tcp_user_timeout",
    "user",
];

/// Those that name files.
const FILES: &[&str] = &[
    "sslcert",
    "sslkey",
    "sslrootcert",
    "sslcrl",
    "sslcrldir",
    "passfile",
    "servicefile",
];

/// Relations that are neither PostgreSQL's nor those of an extension.
const TABLES: &str = "SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace \
    WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_(toast|temp)' \
    AND c.relkind IN ('r','p','v','m','S','f') AND NOT EXISTS \
    (SELECT 1 FROM pg_depend d WHERE d.classid='pg_class'::regclass AND d.objid=c.oid AND d.deptype='e')";

pub struct Postgres {
    source: Source,
    settings: Settings,
    format: &'static str,
    repeatable: bool,
    tunnel: Option<Tunnel>,
    /// `psql` of any version, to ask the server for its own.
    client: Toolbox,
    server: OnceLock<Version>,
    tools: OnceLock<Toolbox>,
    ctx: Ctx,
}

impl Postgres {
    pub fn new(source: &Source, settings: &Settings, repeatable: bool, ctx: &Ctx) -> Result<Self> {
        let formats = ["custom", "directory", "tar", "sql", "drain", "basebackup"];
        let format = choose(Kind::Postgres, settings.format.as_deref(), &formats)?;
        let common = ["tools", "tool-version", "ssh", "container"];
        let of_dumps = [
            "database",
            "table",
            "exclude-table",
            "schema-only",
            "data-only",
            "globals",
        ];
        let mut works = common.to_vec();
        if format != "basebackup" {
            works.extend(of_dumps);
            works.push("column");
        }
        if format == "drain" && settings.data_only {
            let e = err!(
                Usage,
                "an archive of the format drain always has the schema"
            );
            return Err(
                e.with_hint("--data-only takes only the rows out of it when it is restored")
            );
        }
        // No other program makes that one.
        if format != "drain" {
            works.push("tool-arg");
        }
        // Without a format, this may be about restoring, which can use several.
        if matches!(format, "directory" | "drain") || settings.format.is_none() {
            works.push("jobs");
        }
        supports(Kind::Postgres, settings, &works)?;
        if let (Some(db), false) = (&source.database, settings.databases.is_empty()) {
            bail!(
                Usage,
                "the URL names the database {db} already, so there is nothing to choose with database"
            );
        }
        let mut source = source.clone();
        source.params.retain(|(key, _)| {
            let known = PARAMS.contains(&key.as_str());
            if !known && key != "password" {
                ctx.info(format!(
                    "PostgreSQL does not know the parameter {key}, so it is left out"
                ));
            }
            known
        });
        let tunnel = match &settings.ssh {
            Some(through) => {
                if source.hosts.len() > 1 {
                    bail!(Usage, "ssh leads to one host, not to several");
                }
                let (host, port) = source.address();
                Some(Tunnel::open(through, &host, port, ctx)?)
            }
            None => None,
        };
        // The version of the server is not known yet.
        let any = Settings {
            tool_version: None,
            ..settings.clone()
        };
        let wanted = Wanted {
            kind: Kind::Postgres,
            programs: &["psql"],
            server: None,
        };
        let client = tools::find(&wanted, &any, ctx)?;
        Ok(Self {
            source,
            settings: settings.clone(),
            format,
            repeatable,
            tunnel,
            client,
            server: OnceLock::new(),
            tools: OnceLock::new(),
            ctx: ctx.clone(),
        })
    }

    /// The URL without the password, as `cmd` has to see it.
    fn url(&self, database: Option<&str>, cmd: &mut Cmd) -> String {
        let s = &self.source;
        let mut url = String::from("postgresql://");
        if let Some(user) = &s.user {
            url += &format!("{}@", encode(user));
        }
        let mut params: Vec<(String, String)> = Vec::new();
        match &self.tunnel {
            Some(tunnel) => {
                // The name stays, as certificates are for it.
                let (host, _) = s.address();
                url += &format!("{}:{}", bracketed(&host), tunnel.port);
                params.push(("hostaddr".into(), cmd.host("127.0.0.1")));
            }
            None => {
                for (i, (host, port)) in s.hosts.iter().enumerate() {
                    let comma = if i > 0 { "," } else { "" };
                    let host = match host.starts_with('/') {
                        true => cmd.file(host),
                        false => cmd.host(host),
                    };
                    url += &format!("{comma}{}", bracketed(&host));
                    if let Some(port) = port {
                        url += &format!(":{port}");
                    }
                }
            }
        }
        url.push('/');
        url += &encode(database.or(s.database.as_deref()).unwrap_or("postgres"));
        for (key, value) in &s.params {
            let value = match key.as_str() {
                "sslrootcert" if value == "system" => value.clone(),
                key if FILES.contains(&key) => cmd.file(value),
                "host" if value.starts_with('/') => cmd.file(value),
                _ => value.clone(),
            };
            params.push((key.clone(), value));
        }
        for (i, (key, value)) in params.iter().enumerate() {
            url.push(if i > 0 { '&' } else { '?' });
            url += &format!("{key}={}", encode(value));
        }
        url
    }

    /// A program of `toolbox` that connects to `database`.
    fn command<'a>(
        &'a self,
        toolbox: &'a Toolbox,
        name: &str,
        option: &str,
        database: Option<&str>,
    ) -> Cmd<'a> {
        let mut cmd = Cmd::new(toolbox, name, &self.ctx);
        let url = self.url(database, &mut cmd);
        let cmd = cmd.arg(format!("{option}={url}")).env("PGAPPNAME", "drain");
        let cmd = match std::env::var_os("PGCONNECT_TIMEOUT") {
            Some(_) => cmd,
            None => cmd.env("PGCONNECT_TIMEOUT", "20"),
        };
        match &self.source.password {
            Some(password) => cmd.secret("PGPASSWORD", password.expose()),
            None => cmd,
        }
    }

    /// What a query returns, with tabs between columns.
    fn query(&self, database: Option<&str>, sql: &str) -> Result<String> {
        let cmd = self.command(&self.client, "psql", "--dbname", database);
        let out = cmd.args([
            "-X",
            "-A",
            "-t",
            "-q",
            "-w",
            "-F",
            "\t",
            "-v",
            "ON_ERROR_STOP=1",
            "-c",
            sql,
        ]);
        Ok(out.output()?.trim_end().to_string())
    }

    /// What a whole script prints.
    fn ask(&self, script: &str) -> Result<String> {
        let database = self.source.database.as_deref();
        let cmd = self.command(&self.client, "psql", "--dbname", database);
        cmd.args(["-X", "-A", "-t", "-q", "-w", "-f", "-"])
            .answer(script)
    }

    fn server(&self) -> Result<&Version> {
        if self.server.get().is_none() {
            let text = self.query(None, "SHOW server_version")?;
            let version = Version::find(&text)
                .ok_or_else(|| err!(Incompatible, "the server has the version {text:?}"))?;
            let _ = self.server.set(version);
        }
        self.server
            .get()
            .ok_or_else(|| err!(Other, "internal error"))
    }

    /// Programs for a server of this version.
    fn find(&self, server: &Version) -> Result<Toolbox> {
        let wanted = Wanted {
            kind: Kind::Postgres,
            programs: &["pg_dump"],
            server: Some(server.clone()),
        };
        tools::find(&wanted, &self.settings, &self.ctx)
    }

    /// `psql` that understands everything this server has to say.
    fn psql(&self) -> Result<&Toolbox> {
        let server = self.server()?.major();
        // Bodies of functions in SQL came with 14: an older one cuts them into pieces.
        match server < 14 || self.client.version.major() >= 14 {
            true => Ok(&self.client),
            false => self.tools(),
        }
    }

    fn tools(&self) -> Result<&Toolbox> {
        if self.tools.get().is_none() {
            let found = self.find(self.server()?)?;
            let _ = self.tools.set(found);
        }
        self.tools
            .get()
            .ok_or_else(|| err!(Other, "internal error"))
    }

    /// Creates the database if there is none.
    fn ensure(&self, database: &str) -> Result<()> {
        match self.query(Some(database), "SELECT 1") {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            other => return other.map(drop),
        }
        self.ctx.info(format!("creating the database {database}"));
        let name = database.replace('"', "\"\"");
        self.query(
            Some("postgres"),
            &format!("CREATE DATABASE \"{name}\" TEMPLATE template0"),
        )?;
        Ok(())
    }

    fn target<'a>(&'a self, part: &'a Part) -> &'a str {
        let own = self.source.database.as_deref();
        own.or(part.database.as_deref()).unwrap_or("postgres")
    }

    fn restore_sql(&self, database: &str, input: &mut dyn Read) -> Result<()> {
        let cmd = self.transaction(database).args(&self.settings.tool_args);
        if self.wipes() {
            let wipe = self.wipe(database)?;
            return cmd.read_from(&mut wipe.as_bytes().chain(input));
        }
        cmd.read_from(input)
    }

    /// `psql` that does all it reads, or nothing.
    fn transaction(&self, database: &str) -> Cmd<'_> {
        let cmd = self.command(&self.client, "psql", "--dbname", Some(database));
        cmd.args([
            "-X",
            "-q",
            "-w",
            "-v",
            "ON_ERROR_STOP=1",
            "--single-transaction",
            "-f",
            "-",
        ])
    }

    /// Nothing of what is in the database stays, unless only a part is restored.
    fn wipes(&self) -> bool {
        let s = &self.settings;
        s.replace && !s.data_only && s.tables.is_empty()
    }

    /// SQL that removes everything from a database.
    fn wipe(&self, database: &str) -> Result<String> {
        let schemas = self.query(
            Some(database),
            "SELECT format('DROP SCHEMA %I CASCADE;', nspname) FROM pg_namespace \
             WHERE nspname <> 'information_schema' AND nspname !~ '^pg_'",
        )?;
        let right = if self.server()?.major() >= 15 {
            "USAGE"
        } else {
            "ALL"
        };
        Ok(format!(
            "SET client_min_messages=warning;\n{schemas}\nCREATE SCHEMA public;\nGRANT {right} ON SCHEMA public TO PUBLIC;\n"
        ))
    }

    fn restore_archive(&self, part: &Part, database: &str, input: &mut dyn Read) -> Result<()> {
        // The beginning tells which version has written it, and only that or a newer
        // one can read it.
        let mut start = vec![0; 4096];
        let mut len = 0;
        while len < start.len() {
            match input.read(&mut start[len..]).map_err(broken)? {
                0 => break,
                n => len += n,
            }
        }
        start.truncate(len);
        let mut version = self.server()?.clone();
        if let Some(written) = written_by(&start) {
            version = version.max(written);
        }
        let toolbox = self.find(&version)?;
        let mut input = (&start[..]).chain(input);

        let s = &self.settings;
        let parallel = s.jobs > 1 && part.format != "tar";
        // With several connections, there is no transaction around all of it.
        let through_psql = self.wipes() && !parallel;
        let mut cmd = match through_psql {
            true => Cmd::new(&toolbox, "pg_restore", &self.ctx),
            false => self
                .command(&toolbox, "pg_restore", "--dbname", Some(database))
                .args(["-w", "--exit-on-error"]),
        };
        if through_psql {
            // Before version 12, stdout was the default, and `-` a file.
            if toolbox.version.major() >= 12 {
                cmd = cmd.arg("--file=-");
            }
        } else if parallel {
            if self.wipes() {
                self.query(Some(database), &self.wipe(database)?)?;
            }
            cmd = cmd.arg(format!("--jobs={}", s.jobs));
        } else {
            cmd = cmd.arg("--single-transaction");
        }
        if s.replace && !s.data_only && !self.wipes() {
            cmd = cmd.args(["--clean", "--if-exists"]);
        }
        for (given, option) in [
            (s.schema_only, "--schema-only"),
            (s.data_only, "--data-only"),
        ] {
            if given {
                cmd = cmd.arg(option);
            }
        }
        cmd = cmd.args(s.tables.iter().map(|t| format!("--table={t}")));
        cmd = cmd.args(&s.tool_args);
        let run = |cmd: Cmd, input: &mut dyn Read| match through_psql {
            true => cmd.pipe(input, &self.transaction(database), self.wipe(database)?),
            false => cmd.read_from(input),
        };
        let restored = if part.format == "directory" {
            let temp = TempDir::new(s.temp_dir.as_deref())?;
            tar::Archive::new(&mut input)
                .unpack(temp.path())
                .map_err(broken)?;
            // Everything after the end of the archive.
            std::io::copy(&mut input, &mut std::io::sink()).map_err(broken)?;
            let dir = cmd.file(&temp.path().to_string_lossy());
            run(
                cmd.arg("--format=directory").arg(dir),
                &mut std::io::empty(),
            )
        } else if parallel {
            // Several connections need to jump in it.
            let temp = TempDir::new(s.temp_dir.as_deref())?;
            sys::ensure_space(temp.path(), part.size)?;
            let path = temp.join("dump");
            std::io::copy(&mut input, &mut sys::private_file(&path)?).map_err(broken)?;
            let file = cmd.file(&path.to_string_lossy());
            cmd.arg(file).read_from(&mut std::io::empty())
        } else {
            run(cmd.arg(format!("--format={}", part.format)), &mut input)
        };
        restored.map_err(|e| match e.to_string().contains("role \"") {
            true => e.with_hint("--tool-arg=--no-owner --tool-arg=--no-privileges restores without the roles; --globals puts them into the backup"),
            false => e,
        })
    }
}

fn bracketed(host: &str) -> String {
    match host {
        host if host.starts_with('/') => encode(host),
        host if host.contains(':') => format!("[{host}]"),
        host => host.into(),
    }
}

/// The version of `pg_dump` in the header of an archive, which has it as text.
fn written_by(start: &[u8]) -> Option<Version> {
    // In a tar, the table of contents is the first file.
    let header = match start.strip_prefix(b"PGDMP") {
        Some(header) => header,
        None => start.get(512..)?.strip_prefix(b"PGDMP")?,
    };
    // Strings have their length before them. The version of the server comes first.
    let texts = header.split(|b| !(32..127).contains(b));
    let versions = texts.filter_map(|t| {
        let text = std::str::from_utf8(t)
            .ok()?
            .trim_start_matches(|c: char| !c.is_ascii_digit());
        let number = text.split([' ', '(', 'b', 'r', 'd']).next()?;
        (number.contains('.') || text.contains("beta") || text.contains("devel"))
            .then(|| Version::find(number))
            .flatten()
            .filter(|v| (8..100).contains(&v.major()))
    });
    versions.take(2).last()
}

impl Engine for Postgres {
    fn online(&self) -> Result<Box<dyn Online + '_>> {
        Ok(Box::new(online::Live::new(self)?))
    }

    fn info(&self) -> Result<Info> {
        let version = self.server()?.to_string();
        // Before 9.5, there was no way to find out.
        let tls = self
            .query(
                None,
                "SELECT ssl, version, cipher FROM pg_stat_ssl WHERE pid=pg_backend_pid()",
            )
            .ok()
            .and_then(|row| {
                let mut columns = row.split('\t');
                (columns.next()? == "t").then(|| columns.collect::<Vec<_>>().join(", "))
            });
        let sizes = match &self.source.database {
            Some(_) => "SELECT pg_database_size(current_database())",
            None => {
                "SELECT sum(pg_database_size(oid))::bigint FROM pg_database WHERE datallowconn AND has_database_privilege(oid,'CONNECT')"
            }
        };
        Ok(Info {
            kind: None,
            version,
            tls,
            size: self.query(None, sizes).ok().and_then(|n| n.parse().ok()),
            tool: Some(match self.format {
                "drain" => format!("psql {}", self.psql()?),
                _ => format!("pg_dump {}", self.tools()?),
            }),
        })
    }

    fn parts(&self) -> Result<Vec<Part>> {
        if self.format == "basebackup" {
            return Ok(vec![Part::new(None, "basebackup", "tar")]);
        }
        let ext = match self.format {
            "custom" => "dump",
            "sql" => "sql",
            "drain" => "drain",
            _ => "tar",
        };
        let part = |db: &str| Part::new(Some(db), self.format, ext);
        let mut parts = Vec::new();
        if self.settings.globals {
            parts.push(Part::new(None, "globals", "sql"));
        }
        if let Some(db) = &self.source.database {
            parts.push(part(db));
            return Ok(parts);
        }
        let all = self.query(
            None,
            "SELECT datname FROM pg_database WHERE datallowconn AND NOT datistemplate ORDER BY 1",
        )?;
        let all: Vec<&str> = all.lines().collect();
        let wanted = &self.settings.databases;
        if let Some(missing) = wanted.iter().find(|db| !all.contains(&db.as_str())) {
            bail!(NotFound, "there is no database {missing}");
        }
        let chosen = |db: &&&str| wanted.is_empty() || wanted.iter().any(|w| w == **db);
        parts.extend(all.iter().filter(chosen).map(|db| part(db)));
        Ok(parts)
    }

    fn dump(&self, part: &Part, out: &mut dyn Write) -> Result<()> {
        let s = &self.settings;
        match part.format.as_str() {
            "drain" => return self.take(part.database.as_deref(), out),
            "globals" => {
                let toolbox = self.tools()?;
                let mut cmd = self.command(toolbox, "pg_dumpall", "--dbname", None);
                // Clouds do not let anybody read these.
                let readable = "SELECT has_table_privilege('pg_authid', 'SELECT')";
                if self.query(None, readable)? != "t" {
                    self.ctx
                        .warn("the user may not read the passwords of roles, so they are left out");
                    cmd = cmd.arg("--no-role-passwords");
                }
                return cmd.args(["-w", "--globals-only"]).write_to(out);
            }
            "basebackup" => {
                let toolbox = self.tools()?;
                let cmd = self.command(toolbox, "pg_basebackup", "--dbname", Some("postgres"));
                let cmd = cmd.args([
                    "-w",
                    "-D",
                    "-",
                    "--format=tar",
                    "--wal-method=fetch",
                    "--checkpoint=fast",
                ]);
                return cmd.args(&s.tool_args).write_to(out);
            }
            _ => {}
        }
        let toolbox = self.tools()?;
        let mut cmd = self.command(toolbox, "pg_dump", "--dbname", part.database.as_deref());
        // It would compress each table by itself, and worse than all together.
        cmd = cmd.args(["-w", "--compress=0"]);
        for (given, option) in [
            (s.schema_only, "--schema-only"),
            (s.data_only, "--data-only"),
        ] {
            if given {
                cmd = cmd.arg(option);
            }
        }
        cmd = cmd.args(s.tables.iter().map(|t| format!("--table={t}")));
        cmd = cmd.args(
            s.exclude_tables
                .iter()
                .map(|t| format!("--exclude-table={t}")),
        );
        if part.format == "sql" && self.repeatable {
            // Otherwise there is a new one in every dump.
            let help = Cmd::new(toolbox, "pg_dump", &self.ctx)
                .arg("--help")
                .output()?;
            if help.contains("--restrict-key") {
                cmd = cmd.arg("--restrict-key=drain");
            }
        }
        cmd = cmd.args(&s.tool_args);
        match part.format.as_str() {
            "directory" => {
                let temp = TempDir::new(s.temp_dir.as_deref())?;
                let size = format!("SELECT pg_database_size({})", literal(self.target(part)));
                let size = self.query(None, &size).ok().and_then(|n| n.parse().ok());
                sys::ensure_space(temp.path(), size.unwrap_or(0))?;
                // `pg_dump` makes it itself.
                let dir = temp.join("dump");
                let mount = cmd.file(&temp.path().to_string_lossy());
                let inside = match cmd.is_local() {
                    true => dir.to_string_lossy().into_owned(),
                    false => format!("{mount}/dump"),
                };
                cmd.args([
                    "--format=directory".into(),
                    format!("--jobs={}", s.jobs),
                    format!("--file={inside}"),
                ])
                .output()?;
                pack(&dir, out).context("cannot pack the dump")
            }
            "sql" => cmd.arg("--format=plain").write_to(out),
            format => cmd.arg(format!("--format={format}")).write_to(out),
        }
    }

    fn occupied(&self, part: &Part) -> Result<Option<String>> {
        if part.format == "globals" || self.settings.data_only {
            return Ok(None);
        }
        let database = self.target(part);
        match self.query(Some(database), TABLES) {
            Ok(n) if n == "0" => Ok(None),
            Ok(n) => Ok(Some(format!(
                "the database {database} has {n} tables, views or sequences already"
            ))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn occupied_by(&self, part: &Part, archive: &Archive) -> Result<Option<String>> {
        self.in_the_way(part, archive)
    }

    fn load(&self, part: &Part, archive: &Archive) -> Result<()> {
        self.ensure(self.target(part))?;
        self.load_archive(self.target(part), archive)
    }

    fn schema(&self) -> Result<Found> {
        if self.source.database.is_none() {
            bail!(Usage, "the URL names no database: {}", self.source);
        }
        let major = self.server()?.major();
        let mut answer = self.ask(&schema::script(major))?;
        if major < 10
            && let Some(more) = schema::numbers(&answer)
        {
            answer += &self.ask(&more)?;
        }
        schema::read(&answer, major)
    }

    fn restore(&self, part: &Part, input: &mut dyn Read) -> Result<()> {
        if part.format == "globals" {
            // Some of the roles are there already, at least the one that is used.
            let cmd = self.command(&self.client, "psql", "--dbname", None);
            return cmd.args(["-X", "-q", "-w", "-f", "-"]).read_from(input);
        }
        if part.format == "basebackup" {
            let e = err!(
                Usage,
                "a basebackup is the directory of a server, not of a database"
            );
            return Err(e.with_hint(
                "restore it into an empty directory, unpack the tar, and start PostgreSQL there",
            ));
        }
        let database = self.target(part);
        self.ensure(database)?;
        match part.format.as_str() {
            "sql" => self.restore_sql(database, input),
            _ => self.restore_archive(part, database, input),
        }
    }
}

fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_headers() {
        // Of pg_dump 18.1 for a server of version 16.4.
        let mut header = b"PGDMP\x01\x10\x00\x04\x08\x01".to_vec();
        header.extend([0; 40]);
        for text in [
            "shop",
            "16.4 (Debian 16.4-1.pgdg120+2)",
            "18.1 (Debian 18.1-1.pgdg13+2)",
        ] {
            header.extend([0, text.len() as u8, 0, 0, 0]);
            header.extend(text.as_bytes());
        }
        assert_eq!(written_by(&header), Version::find("18.1"));
        let mut tar = vec![0; 512];
        tar.extend(&header);
        assert_eq!(written_by(&tar), Version::find("18.1"));
        assert_eq!(written_by(b"CREATE TABLE"), None);
    }
}
