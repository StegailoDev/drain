//! Makes a `.drain` archive: one moment of a database, however many connections read it.

use super::{Postgres, schema};
use crate::ErrorKind;
use crate::archive::copy::Rows;
use crate::archive::data::{self, BYTES, Column, Group, Index, Level, Role, Sequence, Table};
use crate::archive::export::PIECE;
use crate::archive::values::{Kind, Type, builtin};
use crate::archive::{self, work};
use crate::error::{Error, Result, bail, err};
use crate::schema::text::{literal, quote};
use crate::schema::{Name, Schema};
use crate::settings::{Compress, Settings};
use crate::tools::Talk;
use serde_json::Value as Json;
use std::collections::HashMap;
use std::io::Write;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Mutex, PoisonError};

/// How often a backup begins again because tables have changed just then.
const TRIES: u32 = 5;

/// What a connection has to have, so that values look the same everywhere.
pub const PREPARE: &str = "\
    SET client_min_messages = warning;\n\
    SET standard_conforming_strings = on;\n\
    SELECT set_config(name, '0', false) FROM pg_catalog.pg_settings WHERE name IN ('statement_timeout', \
    'lock_timeout', 'idle_in_transaction_session_timeout', 'idle_session_timeout', 'transaction_timeout');\n\
    SELECT set_config(name, 'off', false) FROM pg_catalog.pg_settings WHERE name IN ('row_security', 'synchronize_seqscans');\n\
    SET datestyle = 'ISO, YMD';\n\
    SET intervalstyle = 'postgres';\n\
    SET timezone = 'UTC';\n\
    SET bytea_output = 'hex';\n\
    SET xmloption = 'content';\n\
    SET lc_monetary = 'C';\n\
    SET extra_float_digits = 3;\n\
    SET client_encoding = 'UTF8';\n\
    SELECT set_config('search_path', '', false);\n";

const BEGIN: &str = "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;\n";

/// Names are not looked up in any schema, so they are written with theirs.
const NOWHERE: &str = "SELECT set_config('search_path', '', false);\n";

pub fn full(name: &Name) -> String {
    format!("{}.{}", quote(&name.schema), quote(&name.name))
}

/// What is in the archive, and how to ask for it.
pub(super) struct Source {
    pub table: Table,
    /// In the encoding of the database.
    pub query: Vec<u8>,
    pages: i64,
}

pub(super) fn level(settings: &Settings) -> Level {
    Level {
        zstd: match settings.compression() {
            Compress::Zstd(level) => level,
            _ => 0,
        },
        long: settings.compress_long,
    }
}

fn lines(answer: &str) -> Result<Vec<Json>> {
    let rows = answer.lines().filter(|line| !line.is_empty());
    let read = |line: &str| {
        serde_json::from_str(line)
            .map_err(|e| err!(Other, "cannot read the answer of psql: {e}: {line:.100}"))
    };
    rows.map(read).collect()
}

fn name_of(row: &Json) -> Option<Name> {
    Some(Name::new(row[0].as_str()?, row[1].as_str()?))
}

fn text(row: &Json, key: &str) -> String {
    row[key].as_str().unwrap_or_default().into()
}

fn number(row: &Json, key: &str) -> i64 {
    row[key].as_i64().unwrap_or_default()
}

/// Neither PostgreSQL's own schemas nor temporary ones.
const OWN: &str =
    "n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_(toast|temp)'";

fn free(class: &str, oid: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend x WHERE x.classid='pg_catalog.{class}'::pg_catalog.regclass \
         AND x.objid={oid} AND x.deptype='e')"
    )
}

/// Tables of extensions whose rows are the user's.
const CONFIG: &str = "(SELECT unnest(e.extconfig) AS oid, unnest(e.extcondition) AS only FROM pg_catalog.pg_extension e)";

/// All tables, also those that have only parts.
fn tables(major: u32) -> String {
    let above = match major >= 11 {
        false => "NULL",
        true => {
            "(WITH RECURSIVE up(oid, deep) AS (SELECT i.inhparent, 1 FROM pg_catalog.pg_inherits i WHERE i.inhrelid=c.oid AND c.relispartition \
             UNION ALL SELECT i.inhparent, deep+1 FROM up JOIN pg_catalog.pg_class uc ON uc.oid=up.oid AND uc.relispartition \
             JOIN pg_catalog.pg_inherits i ON i.inhrelid=up.oid) \
             SELECT json_agg(json_build_array(pn.nspname, pc.relname, p.partstrat) ORDER BY deep) FROM up JOIN pg_catalog.pg_class pc ON pc.oid=up.oid \
             JOIN pg_catalog.pg_namespace pn ON pn.oid=pc.relnamespace JOIN pg_catalog.pg_partitioned_table p ON p.partrelid=pc.oid)"
        }
    };
    let (generated, oids) = (
        if major >= 12 {
            "a.attgenerated=''"
        } else {
            "true"
        },
        if major < 12 { "c.relhasoids" } else { "false" },
    );
    format!(
        "SELECT json_build_object('oid', c.oid::int8, 'schema', n.nspname, 'name', c.relname, 'kind', c.relkind, 'pages', c.relpages, \
         'config', g.oid IS NOT NULL, 'only', g.only, 'above', {above}, 'oids', {oids}, \
         'columns', (SELECT json_agg(json_build_array(a.attname, a.atttypid::int8, format_type(a.atttypid, a.atttypmod)) ORDER BY a.attnum) \
         FROM pg_catalog.pg_attribute a WHERE a.attrelid=c.oid AND a.attnum>0 AND NOT a.attisdropped AND {generated})) \
         FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace LEFT JOIN {CONFIG} g ON g.oid=c.oid \
         WHERE c.relkind IN ('r','p') AND n.nspname !~ '^pg_(toast|temp)' AND (g.oid IS NOT NULL OR {OWN} AND {}) \
         ORDER BY n.nspname<>'public', n.nspname, c.relname;\n",
        free("pg_class", "c.oid")
    )
}

/// The types with these numbers, and all that they consist of.
fn types(major: u32, oids: &[i64]) -> String {
    let list: Vec<String> = oids.iter().map(i64::to_string).collect();
    let several = match major >= 14 {
        true => {
            "UNION ALL SELECT r.rngtypid FROM pg_catalog.pg_range r WHERE r.rngmultitypid=t.oid"
        }
        false => "",
    };
    let of_several = match major >= 14 {
        true => "(SELECT r.rngtypid::int8 FROM pg_catalog.pg_range r WHERE r.rngmultitypid=t.oid)",
        false => "NULL",
    };
    let array = "t.typelem<>0 AND t.typsend='pg_catalog.array_send'::pg_catalog.regproc";
    let parts = "FROM pg_catalog.pg_attribute a WHERE a.attrelid=t.typrelid AND t.typtype='c' AND a.attnum>0 AND NOT a.attisdropped";
    format!(
        "WITH RECURSIVE need(oid) AS (SELECT unnest(ARRAY[{}]::oid[]) UNION SELECT x.oid FROM need JOIN pg_catalog.pg_type t ON t.oid=need.oid \
         CROSS JOIN LATERAL (SELECT t.typelem WHERE {array} UNION ALL SELECT t.typbasetype WHERE t.typtype='d' \
         UNION ALL SELECT r.rngsubtype FROM pg_catalog.pg_range r WHERE r.rngtypid=t.oid {several} UNION ALL SELECT a.atttypid {parts}) x(oid)) \
         SELECT json_build_object('oid', t.oid::int8, 'schema', n.nspname, 'name', t.typname, 'kind', t.typtype, \
         'element', CASE WHEN {array} THEN t.typelem::int8 END, 'base', t.typbasetype::int8, \
         'range', (SELECT r.rngsubtype::int8 FROM pg_catalog.pg_range r WHERE r.rngtypid=t.oid), 'several', {of_several}, \
         'parts', (SELECT json_agg(json_build_array(a.attname, a.atttypid::int8) ORDER BY a.attnum) {parts}), \
         'send', (SELECT p.prosrc FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_language l ON l.oid=p.prolang WHERE p.oid=t.typsend AND l.lanname='internal'), \
         'out', t.typoutput::pg_catalog.regproc::text) \
         FROM pg_catalog.pg_type t JOIN pg_catalog.pg_namespace n ON n.oid=t.typnamespace WHERE t.oid IN (SELECT oid FROM need);\n",
        list.join(",")
    )
}

fn sequences() -> String {
    format!(
        "SELECT json_build_array(n.nspname, c.relname, has_schema_privilege(n.oid, 'USAGE') AND has_table_privilege(c.oid, 'SELECT')) \
         FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE c.relkind='S' \
         AND n.nspname !~ '^pg_(toast|temp)' AND (c.oid IN (SELECT g.oid FROM {CONFIG} g) OR {OWN} AND {});\n",
        free("pg_class", "c.oid")
    )
}

fn filled() -> String {
    format!(
        "SELECT json_build_array(n.nspname, c.relname) FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace \
         WHERE c.relkind='m' AND c.relispopulated AND {OWN} AND {};\n",
        free("pg_class", "c.oid")
    )
}

/// What the schema has no word for, and nobody else tells.
fn missing(major: u32) -> String {
    let names = "string_agg(name, ', ' ORDER BY name)";
    let mut all = vec![
        format!(
            "SELECT 'the owner '||quote_ident(r.rolname)||' of '||{names} FROM (SELECT c.relowner AS owner, c.oid::pg_catalog.regclass::text AS name \
             FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE c.relkind IN ('r','p','v','m','S') AND {OWN} AND {} \
             AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend d WHERE d.classid='pg_catalog.pg_class'::pg_catalog.regclass AND d.objid=c.oid AND d.deptype IN ('a','i') AND c.relkind='S') \
             UNION ALL SELECT p.proowner, p.oid::pg_catalog.regprocedure::text FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace WHERE {OWN} AND {} \
             UNION ALL SELECT n.nspowner, 'schema '||quote_ident(n.nspname) FROM pg_catalog.pg_namespace n WHERE {OWN} AND n.nspname<>'public') o \
             JOIN pg_catalog.pg_roles r ON r.oid=o.owner WHERE r.rolname<>current_user GROUP BY r.rolname",
            free("pg_class", "c.oid"),
            free("pg_proc", "p.oid")
        ),
        format!(
            "SELECT 'default rights of '||{names} FROM (SELECT DISTINCT quote_ident(r.rolname) AS name FROM pg_catalog.pg_default_acl a \
             JOIN pg_catalog.pg_roles r ON r.oid=a.defaclrole) x HAVING count(*)>0"
        ),
        "SELECT 'settings of the database: '||array_to_string(s.setconfig, ', ') FROM pg_catalog.pg_db_role_setting s \
         WHERE s.setrole=0 AND s.setdatabase=(SELECT oid FROM pg_catalog.pg_database WHERE datname=current_database())"
            .into(),
        "SELECT 'settings of roles in the database' WHERE EXISTS (SELECT 1 FROM pg_catalog.pg_db_role_setting s \
         WHERE s.setrole<>0 AND s.setdatabase=(SELECT oid FROM pg_catalog.pg_database WHERE datname=current_database()))"
            .into(),
        "SELECT 'the comment on the database' FROM pg_catalog.pg_database d WHERE d.datname=current_database() \
         AND shobj_description(d.oid, 'pg_database') IS NOT NULL"
            .into(),
        "SELECT 'security labels' WHERE EXISTS (SELECT 1 FROM pg_catalog.pg_seclabel)".into(),
    ];
    if major >= 10 {
        all.push(
            "SELECT 'subscription '||s.subname FROM pg_catalog.pg_subscription s \
             WHERE s.subdbid=(SELECT oid FROM pg_catalog.pg_database WHERE datname=current_database())"
                .into(),
        );
    }
    all.join(";\n") + ";\n"
}

/// Builds the list of types, each behind those that it refers to.
#[derive(Default)]
struct Types {
    rows: HashMap<i64, Json>,
    list: Vec<Type>,
    known: HashMap<i64, Option<u32>>,
    as_text: HashMap<i64, u32>,
}

impl Types {
    fn add(&mut self, row: &Json, kind: Kind) -> u32 {
        self.list.push(Type {
            oid: number(row, "oid") as u32,
            schema: text(row, "schema"),
            name: text(row, "name"),
            kind,
        });
        self.list.len() as u32 - 1
    }

    /// `None` if the binary form of something in it is not known.
    fn binary(&mut self, oid: i64) -> Option<u32> {
        if let Some(known) = self.known.get(&oid) {
            return *known;
        }
        let row = self.rows.get(&oid)?.clone();
        let other = |this: &mut Self, key: &str| this.binary(row[key].as_i64()?);
        let own = text(&row, "schema") == "pg_catalog" && oid < 16384;
        let kind = match builtin(&text(&row, "name")).filter(|_| own) {
            Some(kind) => Some(kind),
            None if !row["element"].is_null() => other(self, "element").map(Kind::Array),
            None => match row["kind"].as_str() {
                Some("e") => Some(Kind::Enum),
                Some("d") => other(self, "base").map(Kind::Domain),
                Some("r") => other(self, "range").map(Kind::Range),
                Some("m") => other(self, "several").map(Kind::Multirange),
                Some("c") => {
                    let parts = row["parts"].as_array().cloned().unwrap_or_default();
                    let parts = parts.iter().map(|part| {
                        let of = self.binary(part[1].as_i64()?)?;
                        Some((part[0].as_str()?.to_string(), of))
                    });
                    parts.collect::<Option<_>>().map(Kind::Composite)
                }
                // It is sent as it is written, as `citext` is.
                _ if row["send"] == "textsend" => Some(Kind::Bytes),
                _ => None,
            },
        };
        let found = kind.map(|kind| self.add(&row, kind));
        self.known.insert(oid, found);
        found
    }

    /// The place in the list, and how to ask for a column.
    fn of_column(&mut self, oid: i64, column: &str) -> Result<(u32, String)> {
        if let Some(at) = self.binary(oid) {
            return Ok((at, column.into()));
        }
        let Some(row) = self.rows.get(&oid).cloned() else {
            bail!(Other, "the column {column} has a type that is not there");
        };
        // Casts to text may be something else. But only one shows XML with all of it.
        let out = match text(&row, "out").as_str() {
            "xml_out" => format!("{column}::text"),
            out => format!("textin({out}({column}))"),
        };
        let at = match self.as_text.get(&oid) {
            Some(at) => *at,
            None => {
                let at = self.add(&row, Kind::Text);
                self.as_text.insert(oid, at);
                at
            }
        };
        Ok((at, out))
    }
}

/// Something that may be gone in a moment: then another try makes sense.
fn passing(e: &Error) -> bool {
    let text = e.to_string();
    e.kind() == ErrorKind::NotFound
        || text.contains("could not obtain lock")
        || text.contains("deadlock detected")
}

impl Postgres {
    /// `psql` that waits for what it is told.
    pub(super) fn talk(&self, database: Option<&str>) -> Result<Talk<'_>> {
        let cmd = self.command(self.psql()?, "psql", "--dbname", database);
        let mut talk = cmd
            .args([
                "-X",
                "-A",
                "-t",
                "-q",
                "-w",
                "-v",
                "ON_ERROR_STOP=1",
                "-f",
                "-",
            ])
            .talk()?;
        talk.ask(PREPARE)?;
        Ok(talk)
    }

    pub(super) fn take(&self, database: Option<&str>, out: &mut dyn Write) -> Result<()> {
        let level = level(&self.settings);
        let mut tries = 0;
        let mut ready = loop {
            tries += 1;
            match self.prepare(database) {
                Err(e) if tries < TRIES && passing(&e) => {
                    self.ctx
                        .info(format!("tables have changed just now, so once more: {e}"));
                }
                other => break other?,
            }
        };
        for missing in &ready.index.missing {
            self.ctx.warn(format!("not in the archive: {missing}"));
        }
        let text = ready.schema.to_text();
        // Otherwise nobody could restore it.
        let again = Schema::parse(&text).map_err(|e| e.of(ErrorKind::Other));
        if again?.fingerprint() != ready.index.fingerprint {
            bail!(
                Other,
                "internal error: the schema does not come back as it was"
            );
        }
        let mut writer = archive::Writer::new(out, &text)?;
        let mut order: Vec<usize> = (0..ready.sources.len()).collect();
        if ready.talks.len() > 1 {
            order.sort_by_key(|i| -ready.sources[*i].pages);
        }
        let queue = Mutex::new(order.into_iter());
        let threads = self.settings.compress_threads;
        let threads = threads.div_ceil(ready.talks.len() as u32);
        let (sources, types) = (&ready.sources, &ready.index.types);
        let ctx = self.ctx.clone();
        // One thread writes what all of them have read.
        let (give, take) = sync_channel::<(usize, data::Packed)>(1);
        let run = |mut talk: Talk, give: SyncSender<(usize, data::Packed)>| -> Result<()> {
            loop {
                let next = queue.lock().unwrap_or_else(PoisonError::into_inner).next();
                let Some(i) = next else {
                    talk.say("COMMIT;\n");
                    return talk.end();
                };
                let source = &sources[i];
                let columns = &source.table.columns;
                talk.say(source.query.as_slice());
                let taken = Rows::new(&mut talk.answers, columns.len()).and_then(|rows| {
                    let pack = |raw: Result<data::Raw>| data::pack(types, columns, &raw?, level);
                    work::in_order(threads, rows, pack, |packed| {
                        ctx.check()?;
                        // If it does not take any more, it says itself why.
                        give.send((i, packed))
                            .map_err(|_| err!(Cancelled, "stopped"))
                    })
                });
                // If psql has ended, it knows better why.
                taken.map_err(|e| match e.kind() {
                    ErrorKind::Connection => talk.why(),
                    _ => e.context(&source.table.name),
                })?;
                talk.ask("")?;
            }
        };
        let talks = std::mem::take(&mut ready.talks);
        let mut groups: Vec<Vec<Group>> = vec![Vec::new(); sources.len()];
        std::thread::scope(|scope| -> Result<()> {
            let (run, mut all) = (&run, Vec::new());
            for talk in talks {
                let give = give.clone();
                all.push(scope.spawn(move || run(talk, give)));
            }
            drop(give);
            let mut written = Ok(());
            for (i, packed) in &take {
                match writer.data.group(packed) {
                    Ok(group) => groups[i].push(group),
                    Err(e) => {
                        written = Err(e);
                        break;
                    }
                }
            }
            drop(take);
            let ended = all.into_iter().map(|thread| match thread.join() {
                Ok(result) => result,
                Err(_) => Err(err!(Other, "internal error")),
            });
            // All of them have to end before the first error is told.
            let ended: Vec<Result<()>> = ended.collect();
            written?;
            ended.into_iter().collect()
        })?;
        let mut index = ready.index;
        for (source, groups) in ready.sources.into_iter().zip(groups) {
            let table = Table {
                groups,
                ..source.table
            };
            index.tables.push(table);
        }
        writer.finish(index)?;
        Ok(())
    }

    /// Opens all connections with the same view, and asks for everything but the rows.
    pub(super) fn prepare(&self, database: Option<&str>) -> Result<Ready<'_>> {
        let major = self.server()?.major();
        let mut talk = self.talk(database)?;
        let list = tables(major);
        let locked = lines(&talk.ask(list.as_str())?)?;
        let same: Vec<Json> = locked.iter().map(|t| t["oid"].clone()).collect();
        talk.say(BEGIN);
        for some in locked.chunks(500) {
            talk.say(lock(some, ""));
        }
        // The first question decides which moment it is. From now on, no table can change.
        let tables = lines(&talk.ask(list.as_str())?)?;
        if !tables.iter().map(|t| &t["oid"]).eq(&same) {
            bail!(NotFound, "a table has come or gone");
        }
        let mut answer = talk.ask(schema::questions(major))?;
        if major < 10
            && let Some(more) = schema::numbers(&answer)
        {
            answer += "\n";
            answer += &talk.ask(more)?;
        }
        let found = schema::read(&answer, major)?;
        talk.ask(NOWHERE)?;
        let facts = "SELECT json_build_object('encoding', getdatabaseencoding(), 'version', current_setting('server_version'), \
             'integers', current_setting('integer_datetimes'), 'objects', (SELECT count(*) FROM pg_catalog.pg_largeobject_metadata));\n";
        let facts = lines(&talk.ask(facts)?)?.pop().unwrap_or_default();
        if facts["integers"] != "on" {
            bail!(
                Incompatible,
                "this server keeps times as floating point numbers, which the format drain does not"
            );
        }

        let settings = &self.settings;
        let chosen = Chosen::new(settings, &tables, &found.schema)?;
        let mut schema = found.schema;
        let mut left_out = found.left_out;
        if !chosen.all {
            let names: Vec<Name> = chosen.names(&tables);
            let part = archive::part::of_schema(&schema, &names, None)?;
            left_out = part.left_out;
            left_out.push("everything but the chosen tables".into());
            schema = part.schema;
        }
        let mut index = Index {
            writer: format!("drain {}", env!("CARGO_PKG_VERSION")),
            server: text(&facts, "version")
                .split(' ')
                .next()
                .unwrap_or_default()
                .into(),
            encoding: text(&facts, "encoding"),
            fingerprint: schema.fingerprint(),
            missing: left_out,
            ..Index::default()
        };
        if chosen.all {
            index
                .missing
                .extend(talk.ask(missing(major))?.lines().map(str::to_string));
        }
        let filled = lines(&talk.ask(filled())?)?;
        let filled: Vec<Name> = filled.iter().filter_map(name_of).collect();
        index.filled = schema.fillable(|view| !filled.contains(view));
        // It was filled when the one that it reads was.
        for view in filled
            .iter()
            .filter(|v| chosen.all && !index.filled.contains(v))
        {
            index.missing.push(format!(
                "the rows of {view}, which reads a materialized view that has none now"
            ));
        }
        let mut sources = Vec::new();
        if settings.schema_only {
            index
                .missing
                .push("all rows, as only the schema was asked for".into());
        } else {
            self.sequences(&mut talk, &mut index, &schema, chosen.all)?;
            sources = self.sources(&mut talk, &mut index, &tables, &chosen, major)?;
            if number(&facts, "objects") > 0 && chosen.all {
                sources.push(objects(&mut index));
            }
        }
        let mut talks = vec![talk];
        let jobs = (settings.jobs as usize).min(sources.len());
        if jobs > 1 {
            let snapshot = talks[0].ask("SELECT pg_export_snapshot();\n")?;
            for _ in 1..jobs {
                let mut other = self.talk(database)?;
                other.say(BEGIN);
                other.say(format!(
                    "SET TRANSACTION SNAPSHOT {};\n",
                    literal(&snapshot)
                ));
                // Somebody may be waiting to change a table. To wait behind them while they
                // wait for the first connection would never end.
                let rows: Vec<Json> = tables
                    .iter()
                    .filter(|t| t["kind"] == "r")
                    .cloned()
                    .collect();
                for some in rows.chunks(500) {
                    other.say(lock(some, " NOWAIT"));
                }
                other.ask(NOWHERE)?;
                talks.push(other);
            }
        }
        // The text of the database stays as it is. But names have to be told in the same way.
        if !matches!(index.encoding.as_str(), "UTF8" | "SQL_ASCII") {
            for source in &mut sources {
                source.query = encoded(&mut talks[0], &source.query, &index.encoding)?;
            }
        }
        let encoding = literal(&index.encoding);
        for talk in &mut talks {
            talk.ask(format!("SET client_encoding = {encoding};\n"))?;
        }
        Ok(Ready {
            talks,
            schema,
            index,
            sources,
        })
    }

    /// How far all sequences have counted.
    fn sequences(
        &self,
        talk: &mut Talk,
        index: &mut Index,
        schema: &Schema,
        all: bool,
    ) -> Result<()> {
        let mut questions = Vec::new();
        for row in lines(&talk.ask(sequences())?)? {
            let Some(name) = name_of(&row) else { continue };
            if !all && !archive::part::has_sequence(schema, &name) {
                continue;
            }
            if row[2] != true {
                index.missing.push(format!(
                    "the value of the sequence {name}, which the user may not read"
                ));
                continue;
            }
            questions.push(format!(
                "SELECT json_build_array({}, {}, last_value::text, is_called) FROM {}",
                literal(&name.schema),
                literal(&name.name),
                full(&name)
            ));
        }
        for some in questions.chunks(200) {
            for row in lines(&talk.ask(some.join(" UNION ALL ") + ";\n")?)? {
                let last = row[2].as_str().and_then(|n| n.parse().ok());
                let (Some(name), Some(last)) = (name_of(&row), last) else {
                    bail!(Other, "cannot read the value of a sequence: {row}");
                };
                let called = row[3] == true;
                index.sequences.push(Sequence { name, last, called });
            }
        }
        index.sequences.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(())
    }

    fn sources(
        &self,
        talk: &mut Talk,
        index: &mut Index,
        tables: &[Json],
        chosen: &Chosen,
        major: u32,
    ) -> Result<Vec<Source>> {
        let columns_of = |t: &Json| t["columns"].as_array().cloned().unwrap_or_default();
        let wanted = tables.iter().filter(|t| t["kind"] == "r" && chosen.has(t));
        let wanted: Vec<&Json> = wanted.collect();
        let mut oids: Vec<i64> = wanted
            .iter()
            .flat_map(|t| columns_of(t))
            .filter_map(|c| c[1].as_i64())
            .collect();
        oids.sort_unstable();
        oids.dedup();
        let mut all = Types::default();
        for row in lines(&talk.ask(types(major, &oids))?)? {
            all.rows.insert(number(&row, "oid"), row);
        }
        let mut sources = Vec::new();
        for t in wanted {
            let name = Name::new(text(t, "schema"), text(t, "name"));
            let (mut columns, mut list) = (Vec::new(), Vec::new());
            for c in columns_of(t) {
                let column = c[0].as_str().unwrap_or_default();
                let (ty, sql) = all.of_column(c[1].as_i64().unwrap_or_default(), &quote(column))?;
                columns.push(Column {
                    name: column.into(),
                    ty,
                    declared: c[2].as_str().unwrap_or_default().into(),
                });
                list.push(sql);
            }
            if t["oids"] == true {
                index
                    .missing
                    .push(format!("the hidden column oid of {name}"));
            }
            // Which hash partition a row is in depends on the computer.
            let above = t["above"].as_array().cloned().unwrap_or_default();
            let hashed = above.iter().any(|p| p[2] == "h");
            let config = t["config"] == true;
            let only = t["only"].as_str().unwrap_or_default();
            let query = format!(
                "COPY (SELECT {} FROM ONLY {} {only}) TO STDOUT (FORMAT binary);\n",
                list.join(", "),
                full(&name)
            );
            sources.push(Source {
                table: Table {
                    role: if config { Role::Extension } else { Role::Rows },
                    through: above.last().filter(|_| hashed).and_then(name_of),
                    name,
                    columns,
                    groups: Vec::new(),
                },
                query: query.into(),
                pages: number(t, "pages"),
            });
        }
        index.types = all.list;
        Ok(sources)
    }
}

/// SQL for a connection that talks in `encoding`. The server knows how to write it.
pub fn encoded(talk: &mut Talk, sql: &[u8], encoding: &str) -> Result<Vec<u8>> {
    if sql.is_ascii() {
        return Ok(sql.into());
    }
    let (sql, encoding) = (literal(&String::from_utf8_lossy(sql)), literal(encoding));
    let hex = talk.ask(format!(
        "SELECT encode(convert_to({sql}, {encoding}), 'hex');\n"
    ))?;
    let digits: Vec<u32> = hex.chars().filter_map(|c| c.to_digit(16)).collect();
    let bytes = digits
        .chunks(2)
        .map(|pair| (pair[0] << 4 | pair[pair.len() - 1]) as u8);
    Ok(bytes.collect())
}

fn lock(tables: &[Json], how: &str) -> String {
    let names = tables.iter().map(|t| {
        format!(
            "ONLY {}",
            full(&Name::new(text(t, "schema"), text(t, "name")))
        )
    });
    let names: Vec<_> = names.collect();
    format!(
        "LOCK TABLE {} IN ACCESS SHARE MODE{how};\n",
        names.join(", ")
    )
}

/// Large objects as a table of pieces. Each has one at least, even if it is empty.
fn objects(index: &mut Index) -> Source {
    let mut column = |name: &str, oid, ty: &str| {
        let at = index
            .types
            .iter()
            .position(|t| t.oid == oid && t.kind != Kind::Text);
        let at = at.unwrap_or_else(|| {
            index.types.push(Type {
                oid,
                schema: "pg_catalog".into(),
                name: ty.into(),
                kind: builtin(ty).unwrap_or(Kind::Bytes),
            });
            index.types.len() - 1
        });
        Column {
            name: name.into(),
            ty: at as u32,
            declared: ty.into(),
        }
    };
    let columns = vec![
        column("object", 26, "oid"),
        column("piece", 23, "int4"),
        column("data", 17, "bytea"),
    ];
    let query = format!(
        "COPY (SELECT m.oid, p.n::int4, lo_get(m.oid, p.n*{PIECE}, {PIECE}) FROM (SELECT oid FROM pg_catalog.pg_largeobject_metadata ORDER BY oid) m, \
         LATERAL (SELECT lo_open(m.oid, 262144) AS fd OFFSET 0) f, LATERAL (SELECT lo_lseek64(f.fd, 0, 2) AS bytes OFFSET 0) s, \
         LATERAL (SELECT lo_close(f.fd) AS closed, s.bytes AS bytes OFFSET 0) e, \
         LATERAL generate_series(0::int8, greatest(e.bytes-1, 0)/{PIECE}+e.closed) p(n)) TO STDOUT (FORMAT binary);\n"
    );
    Source {
        table: Table {
            role: Role::Objects,
            name: Name::new("pg_catalog", "pg_largeobject"),
            columns,
            ..Table::default()
        },
        query: query.into(),
        pages: (BYTES / 8192) as i64,
    }
}

pub(super) struct Ready<'a> {
    talks: Vec<Talk<'a>>,
    pub schema: Schema,
    pub index: Index,
    pub sources: Vec<Source>,
}

/// Which tables `table` and `exclude-table` mean.
struct Chosen {
    all: bool,
    names: Vec<Name>,
}

impl Chosen {
    fn new(settings: &Settings, tables: &[Json], schema: &Schema) -> Result<Self> {
        let (with, without) = (&settings.tables, &settings.exclude_tables);
        let of = |t: &Json| Name::new(text(t, "schema"), text(t, "name"));
        let all = with.is_empty() && without.is_empty();
        let own: Vec<Name> = tables
            .iter()
            .filter(|t| t["config"] != true)
            .map(of)
            .collect();
        let names = archive::part::choose(&own, with, without)?;
        let names = archive::part::with_partitions(schema, &names, without);
        Ok(Self { all, names })
    }

    fn has(&self, table: &Json) -> bool {
        self.all
            || self
                .names
                .contains(&Name::new(text(table, "schema"), text(table, "name")))
    }

    fn names(&self, tables: &[Json]) -> Vec<Name> {
        let all = tables.iter().filter(|t| t["config"] != true && self.has(t));
        all.map(|t| Name::new(text(t, "schema"), text(t, "name")))
            .collect()
    }
}
