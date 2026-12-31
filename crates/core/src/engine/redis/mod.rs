//! Redis and Valkey, which speak the same language. drain does so itself: it takes
//! snapshots as a replica does, and writes them back key by key, so nothing but the
//! usual connection is needed.

mod client;
mod load;
mod rdb;

use super::{Engine, Info, choose, supports};
use crate::catalog::Part;
use crate::codec::broken;
use crate::error::{Result, bail, err};
use crate::event::Ctx;
use crate::net::Stream;
use crate::settings::Settings;
use crate::source::{Kind, Source, TlsMode};
use crate::sys;
use crate::tools::Version;
use crate::tunnel::Tunnel;
use client::Client;
use load::Loader;
use std::cell::{OnceCell, RefCell};
use std::io::{BufReader, Read, Write};

pub struct Redis {
    source: Source,
    settings: Settings,
    format: &'static str,
    /// The number in the URL.
    database: Option<u32>,
    client: RefCell<Client>,
    tls: Option<String>,
    about: OnceCell<About>,
    ctx: Ctx,
    /// After the connection, which ends first.
    _tunnel: Option<Tunnel>,
}

/// What the server says about itself.
struct About {
    kind: Kind,
    version: Version,
    memory: Option<u64>,
}

impl Redis {
    pub fn new(source: &Source, settings: &Settings, ctx: &Ctx) -> Result<Self> {
        let database = source.database.as_deref().map(|db| {
            db.parse::<u32>().map_err(|_| {
                err!(
                    Usage,
                    "databases of {} have numbers, not names like {db}",
                    source.kind
                )
            })
        });
        let database = database.transpose()?;
        let one = database.is_some_and(|db| db > 0);
        let formats: &[&str] = if one {
            &["resp", "rdb"]
        } else {
            &["rdb", "resp"]
        };
        let format = choose(source.kind, settings.format.as_deref(), formats)?;
        if one && settings.format.as_deref() == Some("rdb") {
            bail!(
                Usage,
                "rdb always has all databases: leave the number out of the URL, or use resp"
            );
        }
        supports(source.kind, settings, &["ssh"])?;
        if source.hosts.len() > 1 {
            bail!(Usage, "{} takes one host, not several", source.kind);
        }
        let (host, port) = source.address();
        let tunnel = match &settings.ssh {
            Some(through) => Some(Tunnel::open(through, &host, port, ctx)?),
            None => None,
        };
        let (at, port) = match &tunnel {
            Some(tunnel) => ("127.0.0.1", tunnel.port),
            None => (host.as_str(), port),
        };
        let mut tls = source.tls()?;
        if matches!(source.scheme.as_str(), "rediss" | "valkeys") {
            // As every other client does.
            tls.mode.get_or_insert(TlsMode::VerifyFull);
        }
        let stream = match (source.socket(), tls.mode) {
            (Some(path), _) => Stream::unix(path, ctx)?,
            // There is no way to ask a server whether it could.
            (_, None | Some(TlsMode::Disable | TlsMode::Prefer)) => Stream::tcp(at, port, ctx)?,
            _ => Stream::tls(at, port, &host, &tls, ctx)?,
        };
        let tls = stream.tls.clone();
        let mut client = Client::new(stream);
        if let Some(password) = &source.password {
            match &source.user {
                Some(user) => client.call(&["AUTH", user, password.expose()])?,
                None => client.call(&["AUTH", password.expose()])?,
            };
        }
        if let Some(db) = database {
            client.call(&["SELECT", &db.to_string()])?;
        }
        Ok(Self {
            source: source.clone(),
            settings: settings.clone(),
            format,
            database,
            client: RefCell::new(client),
            tls,
            about: OnceCell::new(),
            ctx: ctx.clone(),
            _tunnel: tunnel,
        })
    }

    fn about(&self) -> Result<&About> {
        if self.about.get().is_none() {
            let text = self.client.borrow_mut().text(&["INFO"])?;
            let field = |name: &str| {
                let mut lines = text.lines();
                lines.find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))
            };
            let valkey = field("valkey_version");
            let version = valkey.or(field("redis_version")).unwrap_or_default();
            if field("cluster_enabled") == Some("1") {
                self.ctx
                    .warn("this is one node of a cluster: only its own keys are taken");
            }
            let _ = self.about.set(About {
                kind: if valkey.is_some() {
                    Kind::Valkey
                } else {
                    Kind::Redis
                },
                version: Version::find(version)
                    .ok_or_else(|| err!(Incompatible, "the server has the version {version:?}"))?,
                memory: field("used_memory").and_then(|n| n.parse().ok()),
            });
        }
        self.about
            .get()
            .ok_or_else(|| err!(Other, "internal error"))
    }

    /// Databases that have keys, and how many.
    fn databases(&self) -> Result<Vec<(u32, u64)>> {
        let text = self.client.borrow_mut().text(&["INFO", "keyspace"])?;
        // db0:keys=60000,expires=0,avg_ttl=0
        let all = text.lines().filter_map(|line| {
            let (db, rest) = line.strip_prefix("db")?.split_once(":keys=")?;
            Some((db.parse().ok()?, rest.split(',').next()?.parse().ok()?))
        });
        Ok(all.collect())
    }

    /// Takes the place of a replica, and gets a snapshot as one.
    fn snapshot(&self, out: &mut dyn Write) -> Result<()> {
        let version = self.about()?.version.to_string();
        let mut client = self.client.borrow_mut();
        client.call(&["REPLCONF", "capa", "eof"])?;
        // Valkey writes for older replicas unless it is told otherwise, and fails if they
        // would not understand something.
        let _ = client.call(&["REPLCONF", "version", &version]);
        // Since Redis 7, without the changes afterwards.
        let _ = client.call(&["REPLCONF", "rdb-only", "1"]);
        client.send(&["SYNC"])?;
        client.snapshot(out).map_err(|e| {
            let hint = "where SYNC is not allowed, --format resp reads the keys one by one";
            match e.hint() {
                None if e.to_string().contains("SYNC")
                    || e.kind() == crate::ErrorKind::PermissionDenied =>
                {
                    e.with_hint(hint)
                }
                _ => e,
            }
        })
    }

    /// Commands that create all keys again.
    fn commands(&self, out: &mut dyn Write) -> Result<()> {
        let modern = self.about()?.version.major() >= 7;
        let databases = match self.database {
            Some(db) => vec![db],
            None => self.databases()?.into_iter().map(|(db, _)| db).collect(),
        };
        let mut client = self.client.borrow_mut();
        for db in databases {
            let db = db.to_string();
            client.call(&["SELECT", &db])?;
            client::write_command(out, &[b"SELECT", db.as_bytes()])?;
            let mut cursor = "0".to_string();
            loop {
                self.ctx.check()?;
                let (next, keys) = client.scan(&cursor)?;
                for key in &keys {
                    client.queue(&[b"DUMP", key])?;
                    client.queue(&[if modern { b"PEXPIRETIME" } else { b"PTTL" }, key])?;
                }
                client.flush()?;
                for key in &keys {
                    let payload = client.reply()?.bytes();
                    let time = client.reply()?.number()?;
                    // It has expired or was deleted since.
                    let Some(payload) = payload else { continue };
                    let at = match time {
                        ..=0 => 0,
                        at if modern => at,
                        // To the second, so that it stays the same in the next backup.
                        left => (sys::now() * 1000 + left + 500) / 1000 * 1000,
                    };
                    let at = at.to_string();
                    client::write_command(
                        out,
                        &[b"RESTORE", key, at.as_bytes(), &payload, b"ABSTTL"],
                    )?;
                }
                if next == "0" {
                    break;
                }
                cursor = next;
            }
        }
        Ok(())
    }
}

impl Engine for Redis {
    fn info(&self) -> Result<Info> {
        let about = self.about()?;
        Ok(Info {
            kind: Some(about.kind),
            version: about.version.to_string(),
            tls: self.tls.clone(),
            size: about.memory,
            tool: None,
        })
    }

    fn parts(&self) -> Result<Vec<Part>> {
        let db = self.database.filter(|_| self.format == "resp");
        let db = db.map(|db| db.to_string());
        Ok(vec![Part::new(db.as_deref(), self.format, self.format)])
    }

    fn dump(&self, part: &Part, out: &mut dyn Write) -> Result<()> {
        match part.format.as_str() {
            "rdb" => self.snapshot(out),
            _ => self.commands(out),
        }
    }

    fn occupied(&self, _: &Part) -> Result<Option<String>> {
        let there = self.databases()?;
        let ours = there
            .iter()
            .filter(|(db, _)| self.database.is_none_or(|d| d == *db));
        let name = match self.database {
            Some(db) => format!("the database {db}"),
            None => "the server".into(),
        };
        Ok(match ours.map(|(_, keys)| keys).sum::<u64>() {
            0 => None,
            n => Some(format!("{name} has {n} keys already")),
        })
    }

    fn restore(&self, part: &Part, input: &mut dyn Read) -> Result<()> {
        let version = self.about()?.version.clone();
        let mut client = self.client.borrow_mut();
        if self.settings.replace {
            client.call(&[if self.database.is_some() {
                "FLUSHDB"
            } else {
                "FLUSHALL"
            }])?;
        }
        let mut loader = Loader::new(&mut client, self.database, &version, &self.ctx);
        let mut input = BufReader::with_capacity(256 << 10, input);
        match part.format.as_str() {
            "rdb" => rdb::read(&mut input, &mut loader)?,
            "resp" => load::commands(&mut input, &mut loader)?,
            other => bail!(Incompatible, "{} cannot restore {other}", self.source.kind),
        }
        loader.finish()?;
        std::io::copy(&mut input, &mut std::io::sink()).map_err(broken)?;
        Ok(())
    }
}
