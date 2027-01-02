//! Changes a database of PostgreSQL while programs use it.
//!
//! Most of what changes a table needs a lock for which all others wait. So each such
//! step gets little time, for the lock and for its work together: if that is not
//! enough, PostgreSQL undoes it, the programs go on, and drain tries again.

use super::follow::{self, QUIET, cast, dollars, misfit, same};
use super::load::Files;
use super::take::full as qualified;
use super::{Postgres, literal};
use crate::archive::data::Role;
use crate::engine::{Engine, Found};
use crate::error::{Error, Result, bail, err};
use crate::migrate::moves::Abilities;
use crate::migrate::plan::{Change, Fill, Given, Rule};
use crate::migrate::state::{self, NOTE};
use crate::migrate::{Cell, Demand, Log, Memory, Merge, Merged, Note, Online};
use crate::schema::sql::{self, full, list, type_sql};
use crate::schema::text::{self, Kind, quote};
use crate::schema::*;
use crate::tools::Talk;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// A lock for one migration at a time, as two numbers: "drain", and this use of it.
const LOCK: &str = "1685217641, 5";

/// Longer than this, drain does not stand in a queue for a lock: PostgreSQL looks for
/// deadlocks after a second, and could end the work of a program for one.
const QUEUE: Duration = Duration::from_millis(900);

/// How long rows are locked while they are filled.
const BATCH: Duration = Duration::from_millis(250);

/// How much is done at once. A part in which nothing had to be done says nothing about
/// the next one, where it may be every row.
struct Pace {
    best: f64,
    /// Seconds for one row, rather too many than too few.
    row: f64,
    size: u64,
    since: Option<Instant>,
}

impl Pace {
    fn new(limit: Duration, size: u64) -> Self {
        Self {
            best: BATCH.min(limit / 10).as_secs_f64(),
            row: 50e-6,
            size,
            since: None,
        }
    }

    /// How long one part may take, before it is tried again with less.
    fn most(&self, limit: Duration) -> Duration {
        match self.size {
            1 => limit,
            _ => Duration::from_secs_f64(self.best * 3.0).min(limit),
        }
    }

    /// `rows` were changed in this time, and there are `each` of them in one piece of the size.
    fn done(&mut self, took: Duration, rows: u64, each: f64, most: u64) {
        self.since = None;
        let took = took.as_secs_f64().max(0.0001);
        if rows >= 100 {
            self.row = (self.row * 0.8).max(took / rows as f64);
        }
        let by_time = self.size as f64 * (self.best / took).clamp(0.25, 2.0);
        let by_rows = self.best / (self.row * each);
        self.size = (by_time.min(by_rows) as u64).clamp(1, most);
    }

    /// Somebody had a row of it, or it took too long. Says whether it is time to give up.
    fn refused(&mut self, give_up: Duration) -> bool {
        self.size = (self.size / 4).max(1);
        self.since.get_or_insert_with(Instant::now).elapsed() > give_up
    }
}

pub struct Live<'a> {
    pub(super) p: &'a Postgres,
    database: String,
    major: u32,
    /// Holds the lock as long as it lives.
    guard: RefCell<Talk<'a>>,
    longest: std::cell::Cell<Duration>,
}

/// What an attempt has come to.
enum Tried {
    Done(String),
    /// Somebody else had the lock, or the time was over.
    Later {
        lock: bool,
        why: Error,
    },
}

fn rows(answer: &str) -> Vec<serde_json::Value> {
    let rows = answer.lines();
    rows.filter_map(|l| serde_json::from_str(l).ok()).collect()
}

impl<'a> Live<'a> {
    pub fn new(p: &'a Postgres) -> Result<Self> {
        let Some(database) = p.source.database.clone() else {
            bail!(
                Usage,
                "the URL has to name the database, as in postgres://host/shop"
            );
        };
        let major = p.server()?.major();
        let mut guard = p.talk(Some(&database))?;
        let got = guard.ask(format!("SELECT pg_catalog.pg_try_advisory_lock({LOCK});\n"))?;
        if got != "t" {
            let e = err!(Busy, "another migration of {database} is running");
            return Err(
                e.with_hint("wait until it has ended: two of them would be in each other's way")
            );
        }
        Ok(Self {
            p,
            database,
            major,
            guard: RefCell::new(guard),
            longest: std::cell::Cell::new(Duration::ZERO),
        })
    }

    /// For so long others may have waited.
    fn held(&self, time: Duration) {
        self.longest.set(self.longest.get().max(time));
    }

    fn limit(&self) -> Duration {
        self.p.settings.max_wait
    }

    /// One attempt. What is in `script` is all of it or nothing.
    fn attempt(&self, script: &str) -> Result<Tried> {
        match self.p.ask(script) {
            Ok(said) => Ok(Tried::Done(said)),
            Err(e) => {
                let text = e.to_string();
                let lock = text.contains("due to lock timeout")
                    || text.contains("deadlock detected")
                    || text.contains("could not obtain lock");
                match lock || text.contains("due to statement timeout") {
                    true => Ok(Tried::Later { lock, why: e }),
                    false => Err(e),
                }
            }
        }
    }

    /// Tries until it is done. Between two attempts, everybody else can work.
    fn insist(&self, what: &str, script: &str, blocks: bool) -> Result<String> {
        let start = Instant::now();
        let (mut pause, mut slow) = (Duration::from_millis(200), 0);
        loop {
            self.p.ctx.check()?;
            self.alive()?;
            let begin = Instant::now();
            let tried = self.attempt(script)?;
            if blocks {
                self.held(begin.elapsed());
            }
            let (lock, why) = match tried {
                Tried::Done(said) => return Ok(said),
                Tried::Later { lock, why } => (lock, why),
            };
            slow += u32::from(!lock);
            // The time is not enough for the work itself, and more attempts are of no use.
            if slow == 3 {
                let e = err!(
                    Busy,
                    "{what}: others would have to wait longer than {}, so nothing of it was done",
                    shown(self.limit())
                );
                return Err(e.with_hint(
                    "--max-wait says how long they may wait. Try it when there is less to do, or give it more time",
                ));
            }
            if start.elapsed() > self.p.settings.give_up {
                let e = err!(
                    Busy,
                    "{what}: no moment for it was found within {}: {why}",
                    shown(self.p.settings.give_up)
                );
                return Err(e.with_hint(
                    "a long transaction may hold the table: pg_stat_activity shows it. Run the same command again, and it goes on where it was",
                ));
            }
            self.p
                .ctx
                .info(format!("{what}: not now, so once more in a moment"));
            self.p.ctx.pause(pause)?;
            pause = (pause * 2).min(Duration::from_secs(10));
        }
    }

    /// The lock is only ours as long as its connection lives.
    fn alive(&self) -> Result<()> {
        self.guard.borrow_mut().ask("SELECT 1;\n").map(drop)
    }

    /// The beginning of each script: names as people write them, little patience, and the
    /// end at the first error.
    fn head(&self, statement: Duration, lock: Duration) -> String {
        format!(
            "\\set ON_ERROR_STOP on\nSET client_min_messages = warning;\nSET check_function_bodies = off;\nSET search_path = public;\n\
             SET standard_conforming_strings = on;\nSET timezone = 'UTC';\nSET idle_in_transaction_session_timeout = 0;\n\
             SET lock_timeout = {};\nSET statement_timeout = {};\n",
            lock.as_millis(),
            statement.as_millis()
        )
    }

    /// Statements that are one for PostgreSQL, so that the time is that of all of them.
    fn block(&self, statements: &[String]) -> String {
        let limit = self.limit();
        let most = limit.mul_f64(0.8);
        let mut body = String::from("BEGIN\n");
        for s in statements {
            body += &format!("EXECUTE {};\n", literal(s.trim_end().trim_end_matches(';')));
        }
        body += "END";
        format!(
            "{}DO {};\n",
            self.head(most, QUEUE.min(limit.mul_f64(0.4))),
            dollars(&body)
        )
    }

    /// Something that nobody waits for.
    fn long(&self, what: &str, statements: &str) -> Result<()> {
        let none = Duration::ZERO;
        let script = format!("{}{statements}", self.head(none, none));
        self.insist(what, &script, false).map(drop)
    }

    /// Something short that is no change of a form.
    pub(super) fn quick(&self, what: &str, statements: &[String]) -> Result<()> {
        if statements.is_empty() {
            return Ok(());
        }
        self.insist(what, &self.block(statements), true).map(drop)
    }

    /// The tables that have rows of this one: itself, or its parts.
    pub(super) fn leaves(&self, table: &Name) -> Result<Vec<Name>> {
        let sql = format!(
            "WITH RECURSIVE t(oid) AS (SELECT {}::pg_catalog.regclass::oid UNION SELECT i.inhrelid FROM pg_catalog.pg_inherits i JOIN t ON i.inhparent=t.oid) \
             SELECT json_build_array(n.nspname, c.relname) FROM t JOIN pg_catalog.pg_class c ON c.oid=t.oid JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace \
             WHERE c.relkind='r' ORDER BY 1::text;\n",
            literal(&qualified(table))
        );
        let answer = self.guard.borrow_mut().ask(sql)?;
        let names = rows(&answer).into_iter();
        Ok(names
            .filter_map(|r| Some(Name::new(r[0].as_str()?, r[1].as_str()?)))
            .collect())
    }

    /// Statements for one change.
    #[allow(clippy::too_many_lines, reason = "one line for each kind")]
    fn sql(&self, change: &Change) -> Result<Vec<String>> {
        let alter =
            |table: &Name, what: String| vec![format!("ALTER TABLE {} {what}", full(table))];
        Ok(match change {
            Change::Make(schema) => {
                let mut all = schema.pieces();
                all.extend(schema.views.iter().map(|v| regain(&v.name)));
                all
            }
            Change::RenameTable { from, to } => {
                let mut all = Vec::new();
                let mut now = from.clone();
                if from.schema != to.schema {
                    all.extend(alter(&now, format!("SET SCHEMA {}", quote(&to.schema))));
                    now.schema.clone_from(&to.schema);
                }
                if from.name != to.name {
                    all.extend(alter(&now, format!("RENAME TO {}", quote(&to.name))));
                }
                all
            }
            Change::Window { name, of, columns } => {
                // So that rules about who may see which rows are those of the program.
                let invoker = match self.major >= 15 {
                    true => " WITH (security_invoker=true)",
                    false => "",
                };
                vec![
                    format!(
                        "CREATE VIEW {}{invoker} AS SELECT {} FROM {}",
                        full(name),
                        list(columns),
                        full(of)
                    ),
                    grants(of, name),
                ]
            }
            Change::CloseWindow(name) => vec![format!("DROP VIEW IF EXISTS {}", full(name))],
            Change::AddColumn {
                table,
                column,
                first,
            } => self.add_column(table, column, first.as_deref()),
            Change::DropColumn { table, column } => {
                alter(table, format!("DROP COLUMN {}", quote(column)))
            }
            Change::RenameColumn { table, from, to } => alter(
                table,
                format!("RENAME COLUMN {} TO {}", quote(from), quote(to)),
            ),
            Change::ChangeType { table, column, ty } => alter(
                table,
                format!("ALTER COLUMN {} TYPE {}", quote(column), type_sql(ty)),
            ),
            Change::Allow { table, column } => alter(
                table,
                format!("ALTER COLUMN {} DROP NOT NULL", quote(column)),
            ),
            Change::Require { table, column } => alter(
                table,
                format!("ALTER COLUMN {} SET NOT NULL", quote(column)),
            ),
            Change::Default {
                table,
                column,
                value,
            } => alter(
                table,
                match value {
                    Some(value) => {
                        format!("ALTER COLUMN {} SET{}", quote(column), sql::default(value))
                    }
                    None => format!("ALTER COLUMN {} DROP DEFAULT", quote(column)),
                },
            ),
            Change::Count {
                table,
                column,
                from,
                to,
            } => self.count(table, column, from.as_ref(), to.as_ref()),
            Change::AddRule { table, rule } => match rule {
                Rule::Check(c) => alter(table, format!("ADD {} NOT VALID", sql::check(c))),
                Rule::Filled { name, column } => alter(
                    table,
                    format!(
                        "ADD CONSTRAINT {} CHECK ({} IS NOT NULL) NOT VALID",
                        quote(name),
                        quote(column)
                    ),
                ),
                Rule::ForeignKey(k) => {
                    let k = ForeignKey {
                        not_valid: true,
                        ..k.clone()
                    };
                    alter(
                        table,
                        format!("ADD CONSTRAINT {} {}", quote(&k.name), sql::foreign_key(&k)),
                    )
                }
                Rule::Other(c) => alter(
                    table,
                    format!("ADD CONSTRAINT {} {}", quote(&c.name), c.definition),
                ),
            },
            Change::DropRule { table, name } => {
                alter(table, format!("DROP CONSTRAINT IF EXISTS {}", quote(name)))
            }
            Change::RenameRule { table, from, to } => alter(
                table,
                format!("RENAME CONSTRAINT {} TO {}", quote(from), quote(to)),
            ),
            Change::Promote {
                table,
                index,
                key,
                primary,
            } => alter(
                table,
                format!(
                    "ADD CONSTRAINT {} {} USING INDEX {}{}",
                    quote(&key.name),
                    if *primary { "PRIMARY KEY" } else { "UNIQUE" },
                    quote(index),
                    sql::timing(key.timing)
                ),
            ),
            Change::DropIndex(name) => vec![format!("DROP INDEX IF EXISTS {}", full(name))],
            Change::RenameIndex { from, to } => {
                vec![format!(
                    "ALTER INDEX {} RENAME TO {}",
                    full(from),
                    quote(to)
                )]
            }
            Change::Options { table, from, to } => {
                let name = |o: &String| o.split('=').next().unwrap_or(o).to_string();
                let gone = from.iter().map(name);
                let gone: Vec<String> =
                    gone.filter(|n| !to.iter().any(|t| name(t) == *n)).collect();
                let mut all = Vec::new();
                if !gone.is_empty() {
                    all.extend(alter(table, format!("RESET ({})", gone.join(", "))));
                }
                if !to.is_empty() {
                    let with = sql::with_options(to);
                    all.extend(alter(
                        table,
                        format!("SET{}", with.trim_start_matches(" WITH")),
                    ));
                }
                all
            }
            Change::Logged { table, logged } => alter(
                table,
                format!("SET {}", if *logged { "LOGGED" } else { "UNLOGGED" }),
            ),
            Change::Follow(f) => {
                let parts = self.leaves(&f.table)?;
                if self.major < 13 && parts != [f.table.clone()] {
                    bail!(
                        Incompatible,
                        "{}: PostgreSQL {} has no triggers that could keep the parts of a table in step",
                        f.table,
                        self.major
                    );
                }
                follow::statements(f)
            }
            Change::Unfollow(table) => follow::remove(table),
            Change::DropTrigger { on, name } => {
                vec![format!("DROP TRIGGER {} ON {}", quote(name), full(on))]
            }
            Change::DropView(v) => {
                let kind = if v.materialized {
                    "MATERIALIZED VIEW"
                } else {
                    "VIEW"
                };
                vec![remember(&v.name), format!("DROP {kind} {}", full(&v.name))]
            }
            Change::DropTables(names) => {
                let names: Vec<String> = names.iter().map(full).collect();
                vec![format!("DROP TABLE {}", names.join(", "))]
            }
            Change::DropFunction(f) => {
                let kind = if f.procedure { "PROCEDURE" } else { "FUNCTION" };
                vec![format!("DROP {kind} {}({})", full(&f.name), f.arguments)]
            }
            Change::DropSequence(name) => vec![format!("DROP SEQUENCE IF EXISTS {}", full(name))],
            Change::ChangeSequence(s) => {
                let o = &s.options;
                let none = |given: Option<i64>, word: &str| match given {
                    Some(_) => String::new(),
                    None => format!(" NO {word}"),
                };
                let cycle = if o.cycle { "" } else { " NO CYCLE" };
                let mut all = vec![format!(
                    "ALTER SEQUENCE {}{}{}{}{cycle}",
                    full(&s.name),
                    sql::sequence_options(o),
                    none(o.min, "MINVALUE"),
                    none(o.max, "MAXVALUE")
                )];
                let owner = match &s.owned_by {
                    Some((table, column)) => format!("{}.{}", full(table), quote(column)),
                    None => "NONE".into(),
                };
                all.push(format!("ALTER SEQUENCE {} OWNED BY {owner}", full(&s.name)));
                all
            }
            Change::DropWords(name) => vec![format!("DROP TYPE {}", full(name))],
            Change::RenameWords { from, to } => {
                vec![format!(
                    "ALTER TYPE {} RENAME TO {}",
                    full(from),
                    quote(&to.name)
                )]
            }
            Change::ChangeDomain { from, to, tighter } => domain(from, to, *tighter),
            Change::DropDomain(name) => vec![format!("DROP DOMAIN {}", full(name))],
            Change::DropOther(o) => vec![drop_other(o)?],
            Change::DropExtension(name) => vec![format!("DROP EXTENSION {}", quote(name))],
            Change::DropSchema(name) => vec![format!("DROP SCHEMA {}", quote(name))],
            Change::Comments { from, to } => {
                let before: BTreeMap<String, Option<String>> =
                    sql::remarks(from).into_iter().collect();
                let mut all = Vec::new();
                for (what, comment) in sql::remarks(to) {
                    let was = before.get(&what);
                    match &comment {
                        Some(text) if was != Some(&comment) => {
                            all.push(format!("COMMENT ON {what} IS {}", literal(text)));
                        }
                        None if was.is_some_and(Option::is_some) => {
                            all.push(format!("COMMENT ON {what} IS NULL"));
                        }
                        _ => {}
                    }
                }
                all
            }
        })
    }

    fn add_column(&self, table: &Name, column: &Column, first: Option<&str>) -> Vec<String> {
        let on = full(table);
        let name = quote(&column.name);
        // What it gets when a row is new is said afterwards: with it, all rows would be
        // written again.
        let plain = Column {
            default: first.map(|sql| Value::Sql(sql.into())),
            auto: None,
            ..column.clone()
        };
        let mut all = vec![format!(
            "ALTER TABLE {on} ADD COLUMN {}",
            sql::column(table, &plain)
        )];
        if let Some(auto) = &column.auto {
            let sequence = full(&auto.sequence);
            let ty = match column.ty {
                Type::BigInt => String::new(),
                _ if self.major < 10 => String::new(),
                _ => format!(" AS {}", type_sql(&column.ty)),
            };
            all.push(format!(
                "CREATE SEQUENCE {sequence}{ty}{} OWNED BY {on}.{name}",
                sql::sequence_options(&auto.options)
            ));
            all.push(format!(
                "ALTER TABLE {on} ALTER COLUMN {name} SET DEFAULT nextval({}::regclass)",
                literal(&sequence)
            ));
        } else if first.is_some() || column.default.is_some() {
            all.push(match &column.default {
                Some(value) => format!(
                    "ALTER TABLE {on} ALTER COLUMN {name} SET{}",
                    sql::default(value)
                ),
                None => format!("ALTER TABLE {on} ALTER COLUMN {name} DROP DEFAULT"),
            });
        }
        all
    }

    /// Another sequence for a column, which goes on where the one before is. The value
    /// was remembered at the beginning, as that one may have gone with its column.
    fn count(
        &self,
        table: &Name,
        column: &str,
        from: Option<&Auto>,
        to: Option<&Auto>,
    ) -> Vec<String> {
        let (on, name) = (full(table), quote(column));
        let mut all = Vec::new();
        if self.major >= 10 {
            all.push(format!(
                "ALTER TABLE {on} ALTER COLUMN {name} DROP IDENTITY IF EXISTS"
            ));
        }
        all.push(format!("ALTER TABLE {on} ALTER COLUMN {name} DROP DEFAULT"));
        if let Some(from) = from {
            all.push(format!("DROP SEQUENCE IF EXISTS {}", full(&from.sequence)));
        }
        let Some(to) = to else {
            return all;
        };
        let sequence = full(&to.sequence);
        let options = sql::sequence_options(&to.options);
        match to.kind {
            AutoKind::Serial => {
                all.push(format!("CREATE SEQUENCE {sequence}{options}"));
                all.push(format!(
                    "ALTER TABLE {on} ALTER COLUMN {name} SET DEFAULT nextval({}::regclass)",
                    literal(&sequence)
                ));
                all.push(format!("ALTER SEQUENCE {sequence} OWNED BY {on}.{name}"));
                if self.major >= 10 {
                    // `serial` counts as far as the column can hold it.
                    all.push(format!(
                        "DO {}",
                        dollars(&format!(
                            "BEGIN EXECUTE (SELECT format('ALTER SEQUENCE %s AS %s', {}, format_type(atttypid, NULL)) FROM pg_catalog.pg_attribute \
                             WHERE attrelid={}::pg_catalog.regclass AND attname={}); END",
                            literal(&sequence),
                            literal(&on),
                            literal(column)
                        ))
                    ));
                }
            }
            kind => {
                let always = if kind == AutoKind::Always {
                    "ALWAYS"
                } else {
                    "BY DEFAULT"
                };
                all.push(format!(
                    "ALTER TABLE {on} ALTER COLUMN {name} ADD GENERATED {always} AS IDENTITY (SEQUENCE NAME {sequence}{options})"
                ));
            }
        }
        all.push(format!(
            "SELECT setval({}::regclass, greatest(1, coalesce(nullif(current_setting('{}', true), '')::int8, (SELECT max({name}) FROM {on}), 1)), \
             coalesce(nullif(current_setting('{}', true), '')::int8, (SELECT max({name}) FROM {on})) IS NOT NULL)",
            literal(&sequence),
            counter(from),
            counter(from)
        ));
        all
    }

    /// Tables that a change is about, and whether nobody may even read them then.
    fn touched(change: &Change) -> Vec<(Name, bool)> {
        match change {
            Change::RenameTable { from: t, .. }
            | Change::AddColumn { table: t, .. }
            | Change::DropColumn { table: t, .. }
            | Change::RenameColumn { table: t, .. }
            | Change::ChangeType { table: t, .. }
            | Change::Allow { table: t, .. }
            | Change::Require { table: t, .. }
            | Change::Default { table: t, .. }
            | Change::Count { table: t, .. }
            | Change::DropRule { table: t, .. }
            | Change::RenameRule { table: t, .. }
            | Change::Promote { table: t, .. }
            | Change::Options { table: t, .. }
            | Change::Logged { table: t, .. }
            | Change::Unfollow(t)
            | Change::DropTrigger { on: t, .. } => vec![(t.clone(), true)],
            Change::Follow(f) => vec![(f.table.clone(), true)],
            Change::DropTables(all) => all.iter().map(|t| (t.clone(), true)).collect(),
            Change::AddRule { table, rule } => match rule {
                Rule::ForeignKey(k) => vec![(table.clone(), false), (k.table.clone(), false)],
                _ => vec![(table.clone(), true)],
            },
            Change::Make(s) => s.triggers.iter().map(|t| (t.on.clone(), false)).collect(),
            _ => Vec::new(),
        }
    }

    /// The table of an archive as a temporary one, and how a row of the table finds its own.
    fn remembered(
        &self,
        talk: &mut Talk,
        files: &Files,
        memory: &Memory,
        into: &str,
        columns: &[String],
    ) -> Result<()> {
        let index = memory.archive.index();
        let found = index
            .tables
            .iter()
            .filter(|t| t.name == memory.table && t.role != Role::Objects);
        let tables: Vec<_> = found.collect();
        let Some(first) = tables.first() else {
            bail!(NotFound, "the archive has no rows of {}", memory.table);
        };
        let schema = memory.schema;
        let model = schema.table(&memory.table);
        // Lists of words may not be there any more, and in an archive they are text.
        let ty = |name: &str| {
            let ty = model.and_then(|t| t.column(name)).map(|c| c.ty.clone());
            let ty = ty.unwrap_or(Type::Text);
            let word = matches!(ty.element(), Type::Named { name, .. } if schema.find_enum(name).is_some());
            match word {
                true if ty.is_list() => "text[]".to_string(),
                true => "text".into(),
                false => type_sql(&ty),
            }
        };
        let all: Vec<String> = columns
            .iter()
            .map(|c| format!("{} {}", quote(c), ty(c)))
            .collect();
        talk.ask(format!("CREATE TEMP TABLE {into} ({});\n", all.join(", ")))?;
        for table in &tables {
            let mut wanted: Vec<usize> = columns
                .iter()
                .filter_map(|c| table.columns.iter().position(|t| t.name == *c))
                .collect();
            // An archive is read from its beginning to its end.
            wanted.sort_unstable();
            if wanted.len() != columns.len() {
                bail!(
                    NotFound,
                    "the archive does not have all columns of {}",
                    first.name
                );
            }
            let into = Name::new("pg_temp", into);
            self.p
                .load_into(talk, memory.archive, table, &wanted, &into, files, true)?;
        }
        Ok(())
    }
}

fn shown(d: Duration) -> String {
    match d.as_millis() {
        ms if ms % 60_000 == 0 && ms > 0 => format!("{}m", ms / 60_000),
        ms if ms % 1000 == 0 => format!("{}s", ms / 1000),
        ms => format!("{ms}ms"),
    }
}

/// Where the value of a sequence is remembered within one transaction.
fn counter(of: Option<&Auto>) -> String {
    let name = of.map(|a| full(&a.sequence)).unwrap_or_default();
    format!("drain.n{}", &blake3::hash(name.as_bytes()).to_hex()[..12])
}

fn rights(name: &Name) -> String {
    format!(
        "drain.r{}",
        &blake3::hash(full(name).as_bytes()).to_hex()[..12]
    )
}

/// Every right on a table or view, as statements about `to`.
fn all_grants(of: &str, to: &str) -> String {
    format!(
        "SELECT string_agg(format('GRANT %s ON %s TO %s%s', a.privilege_type, {to}, CASE a.grantee WHEN 0 THEN 'PUBLIC' \
         ELSE quote_ident(pg_catalog.pg_get_userbyid(a.grantee)) END, CASE WHEN a.is_grantable THEN ' WITH GRANT OPTION' ELSE '' END), ';') \
         FROM pg_catalog.pg_class c, pg_catalog.aclexplode(c.relacl) a WHERE c.oid=pg_catalog.to_regclass({of}) AND a.grantee<>c.relowner"
    )
}

/// The same people may do the same with `to`.
fn grants(of: &Name, to: &Name) -> String {
    let (of, to) = (literal(&full(of)), literal(&full(to)));
    format!(
        "DO {}",
        dollars(&format!(
            "DECLARE g text; BEGIN {} INTO g; IF g IS NOT NULL THEN EXECUTE g; END IF; END",
            all_grants(&of, &to).replacen(
                " FROM pg_catalog.pg_class",
                " AS x FROM pg_catalog.pg_class",
                1
            )
        ))
    )
}

/// A view is made again with the rights that it had.
fn remember(view: &Name) -> String {
    let name = literal(&full(view));
    format!(
        "SELECT set_config('{}', coalesce(({}), ''), true)",
        rights(view),
        all_grants(&name, &name)
    )
}

fn regain(view: &Name) -> String {
    format!(
        "DO {}",
        dollars(&format!(
            "BEGIN IF coalesce(current_setting('{0}', true), '')<>'' THEN EXECUTE current_setting('{0}', true); END IF; END",
            rights(view)
        ))
    )
}

fn domain(from: &Domain, to: &Domain, tighter: bool) -> Vec<String> {
    let name = full(&to.name);
    let alter = |what: String| format!("ALTER DOMAIN {name} {what}");
    let mut all = Vec::new();
    let has = |d: &Domain, c: &Check| {
        let mut checks = d.checks.iter();
        checks.any(|x| x.name == c.name && x.expression == c.expression)
    };
    if tighter {
        for c in from.checks.iter().filter(|c| !has(to, c)) {
            all.push(alter(format!(
                "DROP CONSTRAINT IF EXISTS {}",
                quote(&c.name)
            )));
        }
        for c in to.checks.iter().filter(|c| !has(from, c)) {
            all.push(alter(format!("ADD {}", sql::check(c))));
        }
        if from.nullable && !to.nullable {
            all.push(alter("SET NOT NULL".into()));
        }
        if from.default != to.default {
            all.push(alter(match &to.default {
                Some(value) => format!("SET{}", sql::default(value)),
                None => "DROP DEFAULT".into(),
            }));
        }
        return all;
    }
    for c in from.checks.iter().filter(|c| !has(to, c)) {
        all.push(alter(format!("DROP CONSTRAINT {}", quote(&c.name))));
    }
    if !from.nullable && to.nullable {
        all.push(alter("DROP NOT NULL".into()));
    }
    all
}

/// Things that the model has no word for have names, and some have a table too.
fn drop_other(o: &Other) -> Result<String> {
    let words = text::solid(&o.definition);
    let after = |word: &str| -> Option<String> {
        let at = words.iter().position(|t| t.is(word))? + 1;
        let mut name = words.get(at)?.text.to_string();
        if words.get(at + 1).is_some_and(|t| t.text == ".") {
            name = format!("{name}.{}", words.get(at + 2)?.text);
        }
        Some(name)
    };
    let name = || crate::schema::sql::name_of(&o.name).map_or_else(|| quote(&o.name), |n| full(&n));
    let found = match o.kind.as_str() {
        "policy" => after("policy").zip(after("on")).map(|(p, t)| format!("DROP POLICY {p} ON {t}")),
        "rule" => after("rule").zip(after("to")).map(|(r, t)| format!("DROP RULE {r} ON {t}")),
        "setting" if o.name.ends_with(" row security") => after("table").map(|t| {
            format!("ALTER TABLE {t} DISABLE ROW LEVEL SECURITY; ALTER TABLE {t} NO FORCE ROW LEVEL SECURITY")
        }),
        "setting" if o.name.ends_with(" replica identity") => {
            after("table").map(|t| format!("ALTER TABLE {t} REPLICA IDENTITY DEFAULT"))
        }
        "statistics" => Some(format!("DROP STATISTICS IF EXISTS {}", name())),
        "collation" => Some(format!("DROP COLLATION {}", name())),
        "type" => Some(format!("DROP TYPE {}", name())),
        "event_trigger" => Some(format!("DROP EVENT TRIGGER {}", quote(&o.name))),
        "aggregate" => Some(format!("DROP AGGREGATE {}", o.name)),
        "operator" => Some(format!("DROP OPERATOR {}", o.name)),
        "cast" => o.name.split_once(" as ").map(|(a, b)| format!("DROP CAST ({a} AS {b})")),
        _ => None,
    };
    found.ok_or_else(|| {
        let e = err!(
            Incompatible,
            "drain does not know how to remove {} {}",
            o.kind,
            o.name
        );
        e.with_hint("remove it yourself, and run the same command again")
    })
}

impl Abilities for Live<'_> {
    fn widens(&self, from: &Type, to: &Type) -> bool {
        match (from, to) {
            (Type::VarChar(_), Type::Text | Type::VarChar(None))
            | (Type::Text, Type::VarChar(None)) => true,
            (Type::VarChar(Some(a)), Type::VarChar(Some(b))) => a <= b,
            (Type::Decimal(Some((p, s))), Type::Decimal(Some((q, t)))) => s == t && p <= q,
            (Type::Decimal(Some(_)), Type::Decimal(None)) => true,
            _ => false,
        }
    }

    fn at_once(&self, value: &str) -> bool {
        // Before 11, PostgreSQL writes all rows again for it.
        let tokens = text::solid(value);
        let plain = match tokens.as_slice() {
            [one] => {
                matches!(one.kind, Kind::Text | Kind::Number)
                    || ["true", "false"].iter().any(|w| one.is(w))
            }
            [sign, one] => sign.text == "-" && one.kind == Kind::Number,
            _ => false,
        };
        self.major >= 11 && plain
    }
}

impl Online for Live<'_> {
    fn found(&self) -> Result<Found> {
        self.p.schema()
    }

    fn note(&self) -> Result<Option<Note>> {
        // It has SQL in it that drain runs, so not everybody may have written it.
        let sql = format!(
            "SELECT json_build_array(p.prosrc, r.rolname, r.rolsuper OR r.rolname=current_user OR r.oid=(SELECT datdba FROM pg_catalog.pg_database WHERE datname=current_database())) \
             FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_roles r ON r.oid=p.proowner JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace \
             WHERE p.proname='{NOTE}' AND n.nspname='public' AND p.pronargs=0;\n"
        );
        let answer = rows(&self.guard.borrow_mut().ask(sql)?);
        let Some(row) = answer.first() else {
            return Ok(None);
        };
        if row[2] != true {
            let e = err!(
                PermissionDenied,
                "the function public.{NOTE}, which says how far a migration is, belongs to {}",
                row[1].as_str().unwrap_or_default()
            );
            return Err(e.with_hint("go on as that user, or as the owner of the database"));
        }
        Note::parse(&state::note_text(row[0].as_str().unwrap_or_default())?).map(Some)
    }

    fn set_note(&self, note: Option<&Note>) -> Result<()> {
        let sql = note_sql(note);
        self.insist("the note about the migration", &self.block(&[sql]), false)
            .map(drop)
    }

    fn short(&self, what: &str, changes: &[Change], note: Option<&Note>) -> Result<()> {
        let mut statements = Vec::new();
        // All locks at the beginning, and always in the same order.
        let mut tables: BTreeMap<String, bool> = BTreeMap::new();
        let made: BTreeSet<String> = changes
            .iter()
            .filter_map(|c| match c {
                Change::Make(s) => Some(s.tables.iter().map(|t| full(&t.name)).collect::<Vec<_>>()),
                _ => None,
            })
            .flatten()
            .collect();
        for (table, strict) in changes.iter().flat_map(Self::touched) {
            *tables.entry(full(&table)).or_default() |= strict;
        }
        // Names that only come to be within this step cannot be locked before.
        for c in changes {
            if let Change::RenameTable { to, .. } = c {
                tables.remove(&full(to));
            }
        }
        for (table, strict) in tables.iter().filter(|(t, _)| !made.contains(*t)) {
            let mode = if *strict {
                "ACCESS EXCLUSIVE"
            } else {
                "SHARE ROW EXCLUSIVE"
            };
            statements.push(format!("LOCK TABLE {table} IN {mode} MODE"));
        }
        for c in changes {
            if let Change::Count {
                from: Some(from), ..
            } = c
            {
                let name = full(&from.sequence);
                // A new sequence has not counted yet, and then there is nothing to remember.
                statements.push(format!(
                    "DO {}",
                    dollars(&format!(
                        "BEGIN IF pg_catalog.to_regclass({0}) IS NOT NULL THEN PERFORM set_config('{1}', (SELECT CASE WHEN is_called THEN last_value::text ELSE '' END FROM {name}), true); END IF; END",
                        literal(&name),
                        counter(Some(from))
                    ))
                ));
            }
        }
        for c in changes {
            statements.extend(self.sql(c)?);
        }
        if statements.is_empty() && note.is_none() {
            return Ok(());
        }
        statements.extend(note.map(|n| note_sql(Some(n))));
        self.insist(what, &self.block(&statements), true).map(drop)
    }

    fn word(&self, of: &Name, word: &str, before: Option<&str>) -> Result<()> {
        let place = before
            .map(|w| format!(" BEFORE {}", literal(w)))
            .unwrap_or_default();
        let limit = self.limit();
        // Not within a transaction, at least before version 12.
        let script = format!(
            "{}ALTER TYPE {} ADD VALUE IF NOT EXISTS {}{place};\n",
            self.head(limit, QUEUE.min(limit)),
            full(of),
            literal(word)
        );
        self.insist(&format!("the word {word} of {of}"), &script, true)
            .map(drop)
    }

    fn build(&self, table: &Name, index: &Index) -> Result<bool> {
        let name = full(&Name::new(&table.schema, &index.name));
        let parted = self.leaves(table)? != [table.clone()];
        let sql = sql::index(table, index);
        if parted {
            // PostgreSQL cannot do it on the side for a table with parts.
            self.insist(
                &format!("the index {}", index.name),
                &self.block(&[sql]),
                true,
            )?;
            return Ok(true);
        }
        let sql = sql.replacen("INDEX ", "INDEX CONCURRENTLY ", 1);
        // One that was interrupted is there, but is of no use.
        let script = format!("DROP INDEX CONCURRENTLY IF EXISTS {name};\n{sql};\n");
        match self.long(&format!("the index {}", index.name), &script) {
            Err(e) if e.to_string().contains("could not create unique index") => {
                let script = format!("DROP INDEX CONCURRENTLY IF EXISTS {name};\n");
                self.long(&format!("the index {}", index.name), &script)?;
                self.p.ctx.info(format!("{e}"));
                Ok(false)
            }
            other => other.map(|()| true),
        }
    }

    fn prove(&self, table: &Name, rule: &str) -> Result<()> {
        let sql = format!(
            "ALTER TABLE {} VALIDATE CONSTRAINT {};\n",
            full(table),
            quote(rule)
        );
        self.long(&format!("{rule} of {table}"), &sql)
    }

    fn fill(&self, fill: &Fill, memory: Option<&Memory>, log: Option<&Log>) -> Result<u64> {
        self.fill_table(fill, memory, log)
    }

    fn bring(&self, memory: &Memory, into: &Name) -> Result<()> {
        let (mut talk, files) = self.p.talk_and_files(&self.database)?;
        // Nobody uses it yet, and another attempt may have brought some of them.
        talk.ask(format!("TRUNCATE {};\n", qualified(into)))?;
        let index = memory.archive.index();
        let tables = index.tables.iter();
        for table in tables.filter(|t| t.name == memory.table && t.role != Role::Objects) {
            let all: Vec<usize> = (0..table.columns.len()).collect();
            self.p
                .load_into(&mut talk, memory.archive, table, &all, into, &files, false)?;
        }
        talk.end()
    }

    fn run(&self, what: &str, sql: &str, log: Option<&Log>) -> Result<u64> {
        self.watched(what, log, &|talk| {
            // `UPDATE 12` and the like, as only then somebody sees whether it has done anything.
            talk.ask("\\set QUIET off\n")?;
            let said = talk.ask(format!("{sql}\n;\n"))?;
            talk.ask("\\set QUIET on\n")?;
            let count = |line: &str| -> Option<u64> {
                let words: Vec<&str> = line.split(' ').collect();
                match words[..] {
                    ["UPDATE" | "DELETE" | "MERGE", n] | ["INSERT", _, n] => n.parse().ok(),
                    _ => None,
                }
            };
            Ok(said.lines().filter_map(count).sum::<u64>())
        })
    }

    fn holds(&self, query: &str) -> Result<bool> {
        let query = query.trim().trim_end_matches(';');
        let none = Duration::ZERO;
        let answer = self.p.ask(&format!(
            "{}SET default_transaction_read_only = on;\n{query}\n;\n",
            self.head(none, none)
        ))?;
        match answer.trim() {
            "t" => Ok(true),
            "f" => Ok(false),
            other => bail!(
                Conflict,
                "the query has to say true or false, and says {other:?}"
            ),
        }
    }

    fn hold(&self, view: &View) -> Result<()> {
        let mut all = vec![sql::view(view)];
        all.extend(view.indexes.iter().map(|i| sql::index(&view.name, i)));
        self.long(
            &format!("the view {}", view.name),
            &format!("BEGIN;\n{}COMMIT;\n", sql::script(&all)),
        )
    }

    fn misfits(&self, demands: &[Demand]) -> Result<Vec<u64>> {
        let none = Duration::ZERO;
        let mut script = self.head(none, QUEUE);
        for d in demands {
            let (table, wrong) = self.wrong(d);
            script += &format!("SELECT count(*) FROM {table} AS drain_x WHERE {wrong};\n");
        }
        let answer = self.insist("rows that do not fit", &script, false)?;
        let counts = answer.lines().filter_map(|l| l.trim().parse().ok());
        Ok(counts.collect())
    }

    fn remove(&self, demands: &[Demand], log: &Log) -> Result<()> {
        // What refers to them is among the demands itself.
        let quiet = "BEGIN PERFORM set_config('session_replication_role', 'replica', false); EXCEPTION WHEN insufficient_privilege THEN NULL; END";
        let wrong: Vec<(String, String)> = demands.iter().map(|d| self.wrong(d)).collect();
        self.watched("rows that do not fit", Some(log), &|talk| {
            talk.ask(format!("DO {};\nBEGIN;\n", dollars(quiet)))?;
            loop {
                let mut found = 0;
                for (table, wrong) in &wrong {
                    let n = talk.ask(format!(
                        "WITH drain_d AS (DELETE FROM {table} AS drain_x WHERE {wrong} RETURNING 1) SELECT count(*) FROM drain_d;\n"
                    ))?;
                    found += n.trim().parse::<u64>().unwrap_or(0);
                }
                if found == 0 {
                    return talk.ask("COMMIT;\n").map(drop);
                }
            }
        })
    }

    fn merge(&self, merge: &Merge, log: Option<&Log>) -> Result<Merged> {
        self.merge_rows(merge, log)
    }

    fn longest(&self) -> Duration {
        self.longest.get()
    }

    fn digest(&self, table: &Name, columns: &[String]) -> Result<(u64, String)> {
        let row = match columns.is_empty() {
            true => "''".to_string(),
            false => columns
                .iter()
                .map(|c| format!("coalesce({}::text, '\\x00')", quote(c)))
                .collect::<Vec<_>>()
                .join("||E'\\x1f'||"),
        };
        let sql = format!(
            "SELECT json_build_array(count(*), coalesce(sum(('x'||substr(md5({row}), 1, 15))::bit(60)::int8), 0)::text) FROM {};\n",
            full(table)
        );
        let answer = self.p.ask(&format!(
            "{}{sql}",
            self.head(Duration::ZERO, Duration::ZERO)
        ))?;
        let rows = rows(&answer);
        let row = rows.first().ok_or_else(|| err!(Other, "internal error"))?;
        Ok((
            row[0].as_u64().unwrap_or_default(),
            row[1].as_str().unwrap_or_default().to_string(),
        ))
    }
}

impl Live<'_> {
    /// How a page of a table is asked for, and as many at once as take a quarter of a
    /// second. Rows that somebody is working on are left for the next time around.
    fn fill_table(&self, fill: &Fill, memory: Option<&Memory>, log: Option<&Log>) -> Result<u64> {
        let (mut talk, files) = self.p.talk_and_files(&self.database)?;
        talk.ask(self.head(self.limit(), QUEUE))?;
        let own = match memory {
            Some(_) => "drain_there",
            None => "",
        };
        let (mut joined, mut beside) = (String::new(), String::new());
        let mut keys = Vec::new();
        let mut known: BTreeMap<String, String> = BTreeMap::new();
        if let Some(memory) = memory {
            let mut columns: BTreeSet<String> = memory.key.iter().map(|(_, a)| a.clone()).collect();
            for f in &fill.columns {
                let depends = f.depends.iter().filter_map(|d| memory.columns.get(d));
                columns.extend(depends.cloned());
                columns.extend(memory.values.get(&f.name).cloned());
            }
            let columns: Vec<String> = columns.into_iter().collect();
            talk.ask("SET statement_timeout = 0;\n")?;
            self.remembered(&mut talk, &files, memory, own, &columns)?;
            let on: Vec<String> = memory.key.iter().map(|(_, a)| quote(a)).collect();
            talk.ask(format!(
                "CREATE INDEX ON pg_temp.{own} ({});\nANALYZE pg_temp.{own};\n",
                on.join(", ")
            ))?;
            talk.ask(self.head(self.limit(), QUEUE))?;
            for (i, c) in columns.iter().enumerate() {
                known.insert(c.clone(), format!("drain_m.drain_c{i}"));
            }
            let all = columns.iter().enumerate();
            let all: Vec<String> = all
                .map(|(i, c)| format!("{} AS drain_c{i}", quote(c)))
                .collect();
            let table = quote(&fill.table.name);
            let (mut on, mut same) = (Vec::new(), Vec::new());
            for (i, (live, there)) in memory.key.iter().enumerate() {
                keys.push(format!(", {} AS drain_k{i}", quote(live)));
                on.push(format!("{} = drain_p.drain_k{i}", known[there]));
                same.push(format!("{} = {table}.{}", known[there], quote(live)));
            }
            let found = format!(
                " LEFT JOIN (SELECT true AS drain_found, {} FROM pg_temp.{own}) drain_m ON ",
                all.join(", ")
            );
            joined = format!("{found}{}", on.join(" AND "));
            // For one row, without the list of rows.
            beside = format!("FROM (SELECT 1) drain_one{found}{}", same.join(" AND "));
        }
        let table = quote(&fill.table.name);
        let (mut sets, mut first, mut later) = (Vec::new(), Vec::new(), Vec::new());
        for f in &fill.columns {
            let column = quote(&f.column);
            let value = match &f.value {
                Given::Same(from, ty) => same(&quote(from), ty, &f.ty),
                Given::Sql(sql) => cast(sql, &f.ty),
                Given::Number(of) => format!("nextval({}::regclass)", literal(&full(of))),
                Given::Nothing => "NULL".into(),
            };
            let old = memory.and_then(|m| known.get(m.values.get(&f.name)?));
            let value = match (old, memory) {
                (Some(old), Some(memory)) => {
                    // A value that it comes from may have been changed since.
                    let mut same = vec!["drain_m.drain_found".to_string()];
                    let lists = if f.ty.is_list() { "[]" } else { "" };
                    let given = format!("({old}::text{lists})::{}", type_sql(&f.ty));
                    if let Some((to, column)) = &f.target {
                        same.push(format!(
                            "({old} IS NULL OR EXISTS (SELECT 1 FROM {} AS drain_t WHERE drain_t.{} = {given}))",
                            full(to),
                            quote(column)
                        ));
                    }
                    for d in &f.depends {
                        if let Some(there) = memory.columns.get(d).and_then(|c| known.get(c)) {
                            same.push(format!(
                                "{table}.{}::text IS NOT DISTINCT FROM {there}::text",
                                quote(d)
                            ));
                        }
                    }
                    format!(
                        "CASE WHEN {} THEN {given} ELSE {value} END",
                        same.join(" AND ")
                    )
                }
                _ => value,
            };
            let missing = |column: &str| match &f.misfit {
                Some(m) => misfit(column, m),
                None => format!("{column} IS NULL"),
            };
            sets.push(format!(
                "{column} = CASE WHEN {} THEN {value} ELSE {table}.{column} END",
                missing(&format!("{table}.{column}"))
            ));
            // Only an archive has a value, and not for each row.
            first.push(match (f.is_nothing(), memory) {
                (true, Some(memory)) => match memory.values.get(&f.name) {
                    Some(there) => {
                        let on = memory.key.iter().map(|(live, there)| {
                            format!("drain_t.{} = {table}.{}", quote(there), quote(live))
                        });
                        let on: Vec<String> = on.collect();
                        format!(
                            "({} AND EXISTS (SELECT 1 FROM pg_temp.{own} AS drain_t WHERE {} AND drain_t.{} IS NOT NULL))",
                            missing(&column),
                            on.join(" AND "),
                            quote(there)
                        )
                    }
                    None => "false".into(),
                },
                _ => missing(&column),
            });
            // Rows that somebody was working on come once more, but not those that would stay
            // without a value.
            if !matches!(f.value, Given::Nothing) || old.is_some() {
                let fits = match f.value {
                    // Asking for a number would use it up.
                    Given::Number(_) => "true".to_string(),
                    _ if old.is_some() => {
                        format!("NOT {}", missing(&format!("(SELECT {value} {beside})")))
                    }
                    _ => format!("NOT {}", missing(&value)),
                };
                later.push(format!("({} AND {fits})", missing(&column)));
            }
        }
        let logged = match log {
            Some(log) => self.begin_log(&mut talk, log)?,
            None => Vec::new(),
        };
        // Only what sees this value may do without the triggers.
        talk.ask(format!("SET {QUIET} = 'on';\n"))?;
        if self.has_triggers(&fill.table)? {
            let answer = talk.ask(format!(
                "DO {};\nSHOW session_replication_role;\n",
                dollars(
                    "BEGIN PERFORM set_config('session_replication_role', 'replica', false); EXCEPTION WHEN insufficient_privilege THEN NULL; END"
                )
            ))?;
            if answer.trim() != "replica" {
                self.p.ctx.warn(format!(
                    "{}: its triggers fire for each row that is filled, as this user may not do without them",
                    fill.table
                ));
            }
        }
        let mut done = 0;
        for (i, leaf) in self.leaves(&fill.table)?.iter().enumerate() {
            let on = full(leaf);
            let range = match self.major >= 14 {
                true => {
                    "ctid >= format('(%s,0)', drain_a)::tid AND ctid < format('(%s,0)', drain_b)::tid"
                }
                // Older versions have no such range, but a list does as well.
                false => {
                    "ctid = ANY (ARRAY(SELECT format('(%s,%s)', p, i)::tid FROM generate_series(drain_a, drain_b - 1) p, \
                     generate_series(1, current_setting('block_size')::int / 28) i))"
                }
            };
            let update = |wanted: &[String], wait: &str| {
                if self.major < 12 {
                    // To find rows of a list by their places, it would go through all of it
                    // for each of them.
                    let from = match joined.is_empty() {
                        true => String::new(),
                        false => format!(" FROM (SELECT 1) drain_one{joined}"),
                    };
                    return format!(
                        "FOR drain_p IN SELECT ctid AS drain_row{} FROM ONLY {on} AS {table} WHERE {range} AND ({}) FOR NO KEY UPDATE{wait} LOOP\n      \
                         UPDATE ONLY {on} AS {table} SET {}{from} WHERE {table}.ctid = drain_p.drain_row;\n      \
                         drain_n := drain_n + 1;\n    END LOOP",
                        keys.concat(),
                        wanted.join(" OR "),
                        sets.join(", ")
                    );
                }
                format!(
                    "WITH drain_p AS (SELECT ctid AS drain_row{} FROM ONLY {on} AS {table} WHERE {range} AND ({}) FOR NO KEY UPDATE{wait}) \
                     UPDATE ONLY {on} AS {table} SET {} FROM drain_p{joined} \
                     WHERE {table}.ctid = ANY (ARRAY(SELECT drain_row FROM drain_p)) AND {table}.ctid = drain_p.drain_row",
                    keys.concat(),
                    wanted.join(" OR "),
                    sets.join(", ")
                )
            };
            let again = match later.is_empty() {
                true => "NULL".to_string(),
                false => update(&later, ""),
            };
            let body = format!(
                "\n#variable_conflict use_column\nDECLARE drain_n int8 := 0;{}\nBEGIN\n  IF drain_again THEN\n    {again};\n  \
                 ELSE\n    {};\n  END IF;\n  {}RETURN drain_n;\n\
                 EXCEPTION WHEN lock_not_available OR deadlock_detected OR query_canceled THEN RETURN -1;\nEND\n",
                if self.major < 12 {
                    " drain_p record;"
                } else {
                    ""
                },
                update(&first, " SKIP LOCKED"),
                match self.major {
                    ..12 => "",
                    _ => "GET DIAGNOSTICS drain_n = ROW_COUNT;\n  ",
                }
            );
            talk.ask(format!(
                "CREATE FUNCTION pg_temp.drain_fill_{i}(drain_a int8, drain_b int8, drain_again boolean) RETURNS int8 LANGUAGE plpgsql AS {};\n",
                dollars(&body)
            ))?;
            done += self.walk(
                &mut talk,
                &format!("pg_temp.drain_fill_{i}"),
                leaf,
                !later.is_empty(),
            )?;
        }
        if let Some(log) = log {
            talk.ask("SET statement_timeout = 0;\n")?;
            self.end_log(&mut talk, log, &logged)?;
        }
        talk.end()?;
        Ok(done)
    }

    /// Goes through all pages of a table until no row is left.
    fn walk(&self, talk: &mut Talk, function: &str, leaf: &Name, again: bool) -> Result<u64> {
        let of = literal(&qualified(leaf));
        let size = format!(
            "SELECT pg_catalog.pg_relation_size({of}::pg_catalog.regclass) / current_setting('block_size')::int8;\n",
        );
        // Rows in one page. Nobody may have counted them yet.
        let each = talk.ask(format!(
            "SELECT CASE WHEN reltuples > 0 AND relpages > 0 THEN reltuples / relpages ELSE 100 END FROM pg_catalog.pg_class WHERE oid={of}::pg_catalog.regclass;\n"
        ))?;
        let each: f64 = each.trim().parse().unwrap_or(100.0);
        let mut pace = Pace::new(self.limit(), 32);
        let mut all = 0;
        for round in 0.. {
            let end: u64 = talk.ask(size.as_str())?.trim().parse().unwrap_or(0);
            let (mut at, mut found) = (0, 0);
            while at < end {
                self.p.ctx.check()?;
                let pages = pace.size;
                talk.ask(format!(
                    "SET statement_timeout = {};\n",
                    pace.most(self.limit()).as_millis()
                ))?;
                let start = Instant::now();
                let answer = talk.ask(format!(
                    "SELECT {function}({at}, {}, {});\n",
                    (at + pages).min(end),
                    round > 0
                ))?;
                let took = start.elapsed();
                self.held(took);
                let n: i64 = answer.trim().parse().unwrap_or(0);
                if n < 0 {
                    if pace.refused(self.p.settings.give_up) {
                        let e = err!(Busy, "{leaf}: rows that have to be filled stay locked");
                        return Err(
                            e.with_hint("run the same command again, and it goes on where it was")
                        );
                    }
                    self.p.ctx.pause(Duration::from_millis(200))?;
                    continue;
                }
                at += pages;
                found += n as u64;
                self.p.ctx.advance((pages * 8192) as usize)?;
                pace.done(took, n as u64, each, 8192);
                // Others get their turn, and replicas can follow.
                self.p.ctx.pause(took / 10)?;
            }
            all += found;
            if !again || (round > 0 && found == 0) {
                break;
            }
            if round > 50 {
                bail!(Busy, "{leaf}: new rows come faster than they are filled");
            }
        }
        Ok(all)
    }

    fn has_triggers(&self, table: &Name) -> Result<bool> {
        let sql = format!(
            "SELECT count(*) FROM pg_catalog.pg_trigger WHERE tgrelid={}::pg_catalog.regclass AND NOT tgisinternal AND tgname !~ '^[!~]?drain_';\n",
            literal(&qualified(table))
        );
        Ok(self.guard.borrow_mut().ask(sql)?.trim() != "0")
    }

    /// Work of which nobody knows how long it takes, so somebody has to look whether others
    /// wait for it.
    fn watched<T: Send>(
        &self,
        what: &str,
        log: Option<&Log>,
        work: &(dyn Fn(&mut Talk) -> Result<T> + Sync),
    ) -> Result<T> {
        let limit = self.limit();
        let mut round = 0;
        loop {
            round += 1;
            let mut talk = self.p.talk(Some(&self.database))?;
            talk.ask(format!(
                "{}SET row_security = off;\n",
                self.head(Duration::ZERO, QUEUE)
            ))?;
            let logged = match log {
                Some(log) => self.begin_log(&mut talk, log)?,
                None => Vec::new(),
            };
            let pid = talk.ask("SELECT pg_catalog.pg_backend_pid();\n")?;
            let (done, stopped) = self.watch(talk, pid.trim(), work);
            self.p.ctx.check()?;
            let e = match done {
                Ok((done, mut talk)) => {
                    if let Some(log) = log {
                        self.end_log(&mut talk, log, &logged)?;
                    }
                    talk.end()?;
                    return Ok(done);
                }
                Err(e) => e,
            };
            self.forget(&logged)?;
            let text = e.to_string();
            let lock = text.contains("lock timeout") || text.contains("deadlock detected");
            if !stopped && !lock {
                return Err(e.context(what));
            }
            if round == 3 {
                let e = err!(
                    Busy,
                    "{what}: others had to wait for it longer than {}, so it was stopped",
                    shown(limit)
                );
                return Err(e.with_hint(
                    "let it change fewer rows at once, as with LIMIT and a query below done: that says when it is complete. Or give it more time with --max-wait",
                ));
            }
            self.p.ctx.info(format!(
                "{what}: others had to wait for it, so once more in a moment"
            ));
            self.p.ctx.pause(Duration::from_secs(round))?;
        }
    }

    /// Stops the work if somebody waits for it for too long.
    fn watch<'t, T: Send>(
        &self,
        mut talk: Talk<'t>,
        pid: &str,
        work: &(dyn Fn(&mut Talk) -> Result<T> + Sync),
    ) -> (Result<(T, Talk<'t>)>, bool) {
        let limit = self.limit();
        let question = format!(
            "SELECT pid FROM pg_catalog.pg_stat_activity WHERE wait_event_type='Lock' AND {pid}=ANY(pg_catalog.pg_blocking_pids(pid));\n"
        );
        std::thread::scope(|scope| {
            let work = scope.spawn(move || {
                let done = work(&mut talk)?;
                Ok((done, talk))
            });
            let mut waiting: BTreeMap<String, Instant> = BTreeMap::new();
            let mut stopped = false;
            while !work.is_finished() {
                let pause = limit / 20;
                let most = Duration::from_millis(250);
                std::thread::sleep(pause.clamp(Duration::from_millis(20), most));
                let now = self.guard.borrow_mut().ask(question.as_str());
                let now = now.unwrap_or_default();
                let now: BTreeSet<&str> = now.lines().collect();
                waiting.retain(|p, _| now.contains(p.as_str()));
                for p in now {
                    waiting.entry(p.into()).or_insert_with(Instant::now);
                }
                let long = waiting.values().map(Instant::elapsed).max();
                let long = long.unwrap_or_default();
                self.held(long);
                if (long > limit.mul_f64(0.7) || self.p.ctx.check().is_err()) && !stopped {
                    stopped = true;
                    let stop = format!("SELECT pg_catalog.pg_cancel_backend({pid});\n");
                    let _ = self.guard.borrow_mut().ask(stop);
                }
            }
            let done = work.join();
            let done = done.unwrap_or_else(|_| Err(err!(Other, "internal error")));
            (done, stopped)
        })
    }

    fn wrong(&self, d: &Demand) -> (String, String) {
        match d {
            Demand::Filled { table, column } => {
                (full(table), format!("drain_x.{} IS NULL", quote(column)))
            }
            Demand::Check {
                table, expression, ..
            } => (full(table), format!("NOT ({expression})")),
            Demand::Unique { table, index, key } => {
                let on = full(table);
                let parts: Vec<String> = index
                    .parts
                    .iter()
                    .map(|p| match &p.of {
                        IndexOf::Column(c) => quote(c),
                        IndexOf::Expression(sql) => format!("({sql})"),
                    })
                    .collect();
                let filled: Vec<String> = match index.nulls_equal {
                    true => Vec::new(),
                    false => parts.iter().map(|p| format!("({p}) IS NOT NULL")).collect(),
                };
                let mut only: Vec<String> =
                    index.predicate.iter().map(|p| format!("({p})")).collect();
                only.extend(filled);
                if only.is_empty() {
                    only.push("true".into());
                }
                // The one that has been there longer stays.
                let order = match key.is_empty() {
                    true => "ctid".to_string(),
                    false => list(key),
                };
                (
                    on.clone(),
                    format!(
                        "drain_x.ctid IN (SELECT drain_r FROM (SELECT ctid AS drain_r, row_number() OVER (PARTITION BY {} ORDER BY {order}) AS drain_n \
                         FROM ONLY {on} WHERE {}) drain_y WHERE drain_n > 1)",
                        parts.join(", "),
                        only.join(" AND ")
                    ),
                )
            }
            Demand::Kept { table, from, to } => (
                full(table),
                format!(
                    "drain_x.{} IS NOT NULL AND drain_x.{} IS NULL",
                    quote(from),
                    quote(to)
                ),
            ),
            Demand::Target { table, key } => {
                let given: Vec<String> = key
                    .columns
                    .iter()
                    .map(|c| format!("drain_x.{} IS NOT NULL", quote(c)))
                    .collect();
                let same = key.columns.iter().zip(&key.target);
                let same: Vec<String> = same
                    .map(|(a, b)| format!("drain_t.{} = drain_x.{}", quote(b), quote(a)))
                    .collect();
                (
                    full(table),
                    format!(
                        "{} AND NOT EXISTS (SELECT 1 FROM {} AS drain_t WHERE {})",
                        given.join(" AND "),
                        full(&key.table),
                        same.join(" AND ")
                    ),
                )
            }
        }
    }

    /// Gives back what nobody has touched since: `there` is how the rows were in the form
    /// to come, and `here` how they were right after the last move.
    fn merge_rows(&self, m: &Merge, log: Option<&Log>) -> Result<Merged> {
        let (mut talk, files) = self.p.talk_and_files(&self.database)?;
        talk.ask(self.head(Duration::ZERO, QUEUE))?;
        let keys: Vec<&Cell> = m.columns.iter().filter(|c| c.key).collect();
        let others: Vec<&Cell> = m.columns.iter().filter(|c| !c.key && !c.extra).collect();
        let (live, there, here): (Called, Called, Called) =
            (&|c| quote(&c.live), &|c| quote(&c.there), &|c| {
                quote(&c.here)
            });
        let mut known = vec![(&m.there, "drain_there", there)];
        known.extend(m.here.iter().map(|h| (h, "drain_here", here)));
        for (memory, name, called) in &known {
            let columns = m.columns.iter().map(|c| match *name {
                "drain_there" => c.there.clone(),
                _ => c.here.clone(),
            });
            let columns: Vec<String> = columns.collect();
            self.remembered(&mut talk, &files, memory, name, &columns)?;
            let key: Vec<String> = keys.iter().map(|c| called(c)).collect();
            talk.ask(format!(
                "ALTER TABLE pg_temp.{name} ADD drain_n bigserial;\nCREATE INDEX ON pg_temp.{name} ({});\nCREATE INDEX ON pg_temp.{name} (drain_n);\nANALYZE pg_temp.{name};\n",
                key.join(", ")
            ))?;
        }
        if m.here.is_none() {
            let columns: Vec<String> = m.columns.iter().map(here).collect();
            talk.ask(format!(
                "CREATE TEMP TABLE drain_here AS SELECT {} FROM {} LIMIT 0;\n",
                columns
                    .iter()
                    .zip(&m.columns)
                    .map(|(h, c)| format!("{} AS {h}", live(c)))
                    .collect::<Vec<_>>()
                    .join(", "),
                full(&m.table)
            ))?;
        }
        talk.ask(format!(
            "SET {QUIET} = 'on';\nDO {};\n",
            dollars("BEGIN PERFORM set_config('session_replication_role', 'replica', false); EXCEPTION WHEN insufficient_privilege THEN NULL; END")
        ))?;
        let on = |a: &str, x: Called, b: &str, y: Called| {
            let all = keys.iter().map(|c| format!("{a}.{} = {b}.{}", x(c), y(c)));
            all.collect::<Vec<_>>().join(" AND ")
        };
        let differ = |a: &str, x: Called, b: &str, y: Called| {
            let one = |c: &&Cell| format!("{a}.{}::text IS DISTINCT FROM {b}.{}::text", x(c), y(c));
            let all: Vec<String> = others.iter().map(one).collect();
            match all.is_empty() {
                true => "false".to_string(),
                false => format!("({})", all.join(" OR ")),
            }
        };
        let value = |c: &Cell| {
            let lists = if c.ty.is_list() { "[]" } else { "" };
            format!("t.{}::text{lists}::{}", there(c), type_sql(&c.ty))
        };
        let table = full(&m.table);
        // Cells that are as they were here, and were another one there.
        let set = |c: &&Cell| {
            format!(
                "{0} = CASE WHEN x.{0}::text IS NOT DISTINCT FROM h.{1}::text THEN {2} ELSE x.{0} END",
                live(c),
                here(c),
                value(c)
            )
        };
        let sets: Vec<String> = others.iter().map(set).collect();
        let part = "drain_n BETWEEN drain_a AND drain_b";
        let mut steps = Vec::new();
        if !sets.is_empty() {
            steps.push((
                "drain_here",
                format!(
                    "UPDATE {table} AS x SET {} FROM pg_temp.drain_here h JOIN pg_temp.drain_there t ON {} WHERE h.{part} AND {} AND {}",
                    sets.join(", "),
                    on("h", here, "t", there),
                    on("x", live, "h", here),
                    differ("h", here, "t", there)
                ),
            ));
        }
        // Rows that the last move has made itself.
        let made = format!(
            "{} AND NOT {} AND NOT EXISTS (SELECT 1 FROM pg_temp.drain_there t WHERE {})",
            on("x", live, "h", here),
            differ("x", live, "h", here),
            on("h", here, "t", there)
        );
        steps.push((
            "drain_here",
            format!(
                "DELETE FROM {table} AS x USING pg_temp.drain_here h WHERE h.{part} AND {made}"
            ),
        ));
        if m.here.is_none() || m.only_rows {
            steps.clear();
        }
        // Rows that it has taken out.
        let names: Vec<String> = m.columns.iter().map(live).collect();
        let values: Vec<String> = m.columns.iter().map(value).collect();
        let over = match self.major >= 10 {
            true => " OVERRIDING SYSTEM VALUE",
            false => "",
        };
        let targets = m.targets.iter().filter_map(|k| {
            let cell = |c: &String| m.columns.iter().find(|x| x.live == *c);
            let own: Option<Vec<&Cell>> = k.columns.iter().map(cell).collect();
            let own = own?;
            let none = own.iter().map(|c| format!("t.{} IS NULL", there(c)));
            let same = own.iter().zip(&k.target);
            let same = same.map(|(c, to)| format!("o.{} = {}", quote(to), value(c)));
            Some(format!(
                " AND ({} OR EXISTS (SELECT 1 FROM {} o WHERE {}))",
                none.collect::<Vec<_>>().join(" OR "),
                full(&k.table),
                same.collect::<Vec<_>>().join(" AND ")
            ))
        });
        let targets: String = targets.collect();
        steps.push((
            "drain_there",
            format!(
                "INSERT INTO {table} ({}){over} SELECT {} FROM pg_temp.drain_there t WHERE t.{part} AND NOT EXISTS (SELECT 1 FROM pg_temp.drain_here h WHERE {}) \
                 AND NOT EXISTS (SELECT 1 FROM {table} x WHERE {}){targets} ON CONFLICT DO NOTHING",
                names.join(", "),
                values.join(", "),
                on("h", here, "t", there),
                on("x", live, "t", there)
            ),
        ));
        let log = match log {
            Some(log) => Some((log, self.begin_log(&mut talk, log)?)),
            None => None,
        };
        let mut all = 0;
        for (of, sql) in steps {
            match self.in_parts(&mut talk, of, &sql)? {
                Merged::Rows(n) => all += n,
                forbidden => {
                    // What went already has to be known too.
                    if let Some((log, written)) = &log {
                        self.end_log(&mut talk, log, written)?;
                    }
                    return Ok(forbidden);
                }
            }
        }
        if let Some((log, written)) = &log {
            self.end_log(&mut talk, log, written)?;
        }
        talk.end()?;
        Ok(Merged::Rows(all))
    }

    /// Does something for some rows of a list at a time, so that nobody waits for long.
    fn in_parts(&self, talk: &mut Talk, of: &str, sql: &str) -> Result<Merged> {
        let most = talk.ask(format!(
            "SELECT coalesce(max(drain_n), 0) FROM pg_temp.{of};\n"
        ))?;
        let most: u64 = most.trim().parse().unwrap_or(0);
        talk.ask(format!(
            "CREATE OR REPLACE FUNCTION pg_temp.drain_part(drain_a int8, drain_b int8) RETURNS text LANGUAGE plpgsql AS {};\n",
            dollars(&format!(
                "\n#variable_conflict use_column\nDECLARE drain_c int8 := 0; drain_rule text;\nBEGIN\n  {sql};\n  GET DIAGNOSTICS drain_c = ROW_COUNT;\n  RETURN to_json(drain_c);\n\
                 EXCEPTION WHEN lock_not_available OR deadlock_detected THEN RETURN '-1';\n\
                 WHEN unique_violation OR check_violation THEN\n  GET STACKED DIAGNOSTICS drain_rule = CONSTRAINT_NAME;\n  RETURN to_json(drain_rule);\nEND\n"
            ))
        ))?;
        let mut pace = Pace::new(self.limit(), 500);
        let (mut at, mut all) = (1, 0);
        while at <= most {
            self.p.ctx.check()?;
            let start = Instant::now();
            let last = at + pace.size - 1;
            let answer = talk.ask(format!("SELECT pg_temp.drain_part({at}, {last});\n"))?;
            let answer: serde_json::Value = serde_json::from_str(answer.trim()).unwrap_or_default();
            if let Some(rule) = answer.as_str() {
                return Ok(Merged::Forbidden(rule.into()));
            }
            let n = answer.as_i64().unwrap_or(0);
            if n < 0 {
                if pace.refused(self.p.settings.give_up) {
                    let e = err!(Busy, "rows that have to come back stay locked");
                    return Err(
                        e.with_hint("run the same command again, and it goes on where it was")
                    );
                }
                self.p.ctx.pause(Duration::from_millis(200))?;
                continue;
            }
            (at, all) = (last + 1, all + n as u64);
            let took = start.elapsed();
            self.held(took);
            pace.done(took, n as u64, 1.0, 100_000);
            self.p.ctx.pause(took / 10)?;
        }
        Ok(Merged::Rows(all))
    }
}

/// How a column is called in one of three places.
type Called<'a> = &'a dyn Fn(&Cell) -> String;

/// The note is a function that only returns a text, as tables of drain are nobody's wish.
fn note_sql(note: Option<&Note>) -> String {
    match note {
        Some(note) => format!(
            "CREATE OR REPLACE FUNCTION public.{NOTE}() RETURNS text LANGUAGE sql AS {}",
            follow::dollars(&format!("SELECT {}", literal(&note.to_string())))
        ),
        None => format!("DROP FUNCTION IF EXISTS public.{NOTE}()"),
    }
}
