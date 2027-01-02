//! Which rows drain changes itself, while programs change others.
//!
//! For the time of such work, a trigger writes rows down as they were and as they are
//! then. It only does so for the connection that does the work, and into temporary
//! tables that nobody else sees. Two archives are made of that.

use super::follow::dollars;
use super::online::Live;
use super::take::{encoded, full, level};
use super::{Postgres, literal};
use crate::archive::copy::Rows;
use crate::archive::{self, data};
use crate::catalog::Part;
use crate::engine::{Engine, Info};
use crate::error::{Result, bail};
use crate::migrate::moves::OWN;
use crate::migrate::{Log, Logged};
use crate::schema::text::quote;
use crate::schema::{Name, sql::list};
use crate::tools::Talk;
use std::cell::RefCell;
use std::io::{Read, Write};

/// A setting of the connection whose changes are written down.
const ON: &str = "drain.log";
const TRIGGERS: [&str; 2] = ["drain_log", "drain_log_changes"];

fn function(table: &Name) -> Name {
    let name = crate::migrate::moves::aside(&format!("log_{}", table.name));
    debug_assert!(name.starts_with(OWN));
    Name::new(&table.schema, name)
}

/// What is written down, and where.
pub struct Written {
    /// The table itself, or a part of it that has rows.
    table: Name,
    temp: String,
    key: Vec<String>,
}

pub fn remove(table: &Name) -> Vec<String> {
    let mut all: Vec<String> = TRIGGERS
        .iter()
        .map(|t| format!("DROP TRIGGER IF EXISTS {t} ON {}", full(table)))
        .collect();
    all.push(format!(
        "DROP FUNCTION IF EXISTS {}()",
        full(&function(table))
    ));
    all
}

fn install(w: &Written, of: &Logged) -> Vec<String> {
    let (table, function) = (full(&w.table), full(&function(&w.table)));
    let into = format!(
        "INSERT INTO pg_temp.{} SELECT nextval('pg_temp.drain_log_n'),",
        w.temp
    );
    let body = format!(
        "\nBEGIN\n  IF TG_OP <> 'INSERT' THEN {into} false, OLD.*; END IF;\n  \
         IF TG_OP <> 'DELETE' THEN {into} true, NEW.*; END IF;\n  RETURN NULL;\nEND\n"
    );
    let on = format!("current_setting('{ON}', true) = 'on'");
    let changed: Vec<String> = of
        .columns
        .iter()
        .map(|c| format!("OLD.{0}::text IS DISTINCT FROM NEW.{0}::text", quote(c)))
        .collect();
    let mut all = remove(&w.table);
    all.push(format!(
        "CREATE FUNCTION {function}() RETURNS trigger LANGUAGE plpgsql AS {}",
        dollars(&body)
    ));
    for (name, when, only) in [
        (TRIGGERS[0], "INSERT OR DELETE", on.clone()),
        (
            TRIGGERS[1],
            "UPDATE",
            format!("{on} AND ({})", changed.join(" OR ")),
        ),
    ] {
        all.push(format!(
            "CREATE TRIGGER {name} AFTER {when} ON {table} FOR EACH ROW WHEN ({only}) EXECUTE PROCEDURE {function}()"
        ));
        // Also for work that does without the triggers of the program.
        all.push(format!("ALTER TABLE {table} ENABLE ALWAYS TRIGGER {name}"));
    }
    all
}

impl Live<'_> {
    /// From now on, what `talk` changes is written down.
    pub(super) fn begin_log(&self, talk: &mut Talk, log: &Log) -> Result<Vec<Written>> {
        let mut all: Vec<Written> = Vec::new();
        let mut statements = Vec::new();
        for of in &log.tables {
            for table in self.leaves(&of.table)? {
                if all.iter().any(|w| w.table == table) {
                    continue;
                }
                let written = Written {
                    temp: format!("drain_log_{}", all.len()),
                    key: of.key.clone(),
                    table,
                };
                statements.extend(install(&written, of));
                all.push(written);
            }
        }
        self.quick("a log of what is changed", &statements)?;
        let mut script = format!("CREATE TEMP SEQUENCE drain_log_n;\nSET {ON} = 'on';\n");
        for w in &all {
            script += &format!(
                "CREATE TEMP TABLE {} AS SELECT 0::int8 AS drain_n, false AS drain_new, t.* FROM ONLY {} t LIMIT 0;\n",
                w.temp,
                full(&w.table)
            );
        }
        talk.ask(script)?;
        Ok(all)
    }

    /// Passes on what was written down, if anything was.
    pub(super) fn end_log(&self, talk: &mut Talk, log: &Log, all: &[Written]) -> Result<()> {
        talk.ask(format!("SET {ON} = 'off';\n"))?;
        let counts: Vec<String> = all
            .iter()
            .map(|w| format!("(SELECT count(*) FROM pg_temp.{})", w.temp))
            .collect();
        let count = talk.ask(format!("SELECT {};\n", counts.join(" + ")))?;
        if count.trim() != "0" {
            let talk = RefCell::new(talk);
            let picture = |new| Picture {
                p: self.p,
                talk: &talk,
                all,
                new,
            };
            (log.keep)(&picture(false), &picture(true))?;
        }
        self.forget(all)
    }

    pub(super) fn forget(&self, all: &[Written]) -> Result<()> {
        let statements: Vec<String> = all.iter().flat_map(|w| remove(&w.table)).collect();
        self.quick("a log of what is changed", &statements)
    }
}

/// The rows that were changed, as they were before all of it, or as they are after it.
struct Picture<'a, 'b, 'c> {
    p: &'a Postgres,
    talk: &'a RefCell<&'b mut Talk<'c>>,
    all: &'a [Written],
    new: bool,
}

impl Engine for Picture<'_, '_, '_> {
    fn info(&self) -> Result<Info> {
        self.p.info()
    }

    fn parts(&self) -> Result<Vec<Part>> {
        Ok(vec![Part::new(
            self.p.source.database.as_deref(),
            "drain",
            "drain",
        )])
    }

    fn dump(&self, part: &Part, out: &mut dyn Write) -> Result<()> {
        let ready = self.p.prepare(part.database.as_deref())?;
        let mut writer = archive::Writer::new(out, &ready.schema.to_text())?;
        let mut index = ready.index;
        index.missing = vec!["all rows that a step of a migration has not changed".into()];
        let mut talk = self.talk.borrow_mut();
        let encoding = index.encoding.clone();
        let mut sources = Vec::new();
        for source in ready.sources {
            let Some(w) = self.all.iter().find(|w| w.table == source.table.name) else {
                continue;
            };
            let key = list(&w.key);
            let (order, not) = if self.new {
                (" DESC", "")
            } else {
                ("", "NOT ")
            };
            let rows = format!(
                "(SELECT * FROM (SELECT DISTINCT ON ({key}) * FROM pg_temp.{} ORDER BY {key}, drain_n{order}) drain_l WHERE {not}drain_new) drain_l",
                w.temp
            );
            let from = format!("ONLY {} ", full(&w.table));
            // The question is in the encoding of the database.
            let mut code = |sql: String| match encoding.as_str() {
                "UTF8" | "SQL_ASCII" => Ok(sql.into_bytes()),
                encoding => encoded(&mut talk, sql.as_bytes(), encoding),
            };
            let (from, rows) = (code(from)?, code(rows)?);
            let Some(query) = replaced(&source.query, &from, &rows) else {
                bail!(Other, "internal error: {} has no rows to ask for", w.table);
            };
            sources.push((source, query));
        }
        talk.ask(format!("SET client_encoding = {};\n", literal(&encoding)))?;
        for (source, query) in sources {
            talk.say(query.as_slice());
            let mut groups = Vec::new();
            let columns = &source.table.columns;
            let rows = Rows::new(&mut talk.answers, columns.len())?;
            for raw in rows {
                let packed = data::pack(&index.types, columns, &raw?, level(&self.p.settings))?;
                groups.push(writer.data.group(packed)?);
                self.p.ctx.check()?;
            }
            talk.ask("")?;
            index.tables.push(data::Table {
                groups,
                ..source.table
            });
        }
        talk.ask("SET client_encoding = 'UTF8';\n")?;
        writer.finish(index)?;
        Ok(())
    }

    fn occupied(&self, _: &Part) -> Result<Option<String>> {
        Ok(None)
    }

    fn restore(&self, _: &Part, _: &mut dyn Read) -> Result<()> {
        bail!(Usage, "this is only for backups")
    }
}

fn replaced(text: &[u8], what: &[u8], with: &[u8]) -> Option<Vec<u8>> {
    let at = text.windows(what.len()).position(|w| w == what)?;
    Some([&text[..at], with, &text[at + what.len()..]].concat())
}
