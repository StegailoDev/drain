//! Runs the steps between two versions of a schema in a database that is in use.
//!
//! * [`moves`] says what becomes of each table and column. A way back is a move too.
//! * [`plan`] makes changes of it, in an order in which programs do not notice them.
//! * [`work`] does them one after another, with archives before whatever goes.
//! * An engine that is [`Online`] makes its own language of each change.
//!
//! drain has no tables in the database. Which step is next says the schema itself. Only
//! while both forms are there, a [`Note`] is there too.

pub mod alike;
pub mod moves;
pub mod plan;
pub mod state;
pub mod work;

use crate::archive::Archive;
use crate::engine::{Engine, Found};
use crate::error::{Result, err};
use crate::schema::{ForeignKey, Index, Name, Schema, Type, View};
use moves::{Abilities, Move};
use plan::{Change, Fill, Stage};
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

/// A database that can change while programs use it.
///
/// Whoever implements this takes care that no write waits for longer than the limit of
/// the settings, and that whatever was interrupted can be done again.
pub trait Online: Abilities {
    fn found(&self) -> Result<Found>;

    fn note(&self) -> Result<Option<Note>>;

    fn set_note(&self, note: Option<&Note>) -> Result<()>;

    /// Does all of these or none, and changes the note together with them.
    fn short(&self, what: &str, changes: &[Change], note: Option<&Note>) -> Result<()>;

    fn word(&self, of: &Name, word: &str, before: Option<&str>) -> Result<()>;

    /// `false` if rows have the same value in an index that does not allow it.
    fn build(&self, table: &Name, index: &Index) -> Result<bool>;

    fn prove(&self, table: &Name, rule: &str) -> Result<()>;

    fn fill(&self, fill: &Fill, memory: Option<&Memory>, log: Option<&Log>) -> Result<u64>;

    /// Puts the rows of an archive into a table that nobody uses yet.
    fn bring(&self, memory: &Memory, into: &Name) -> Result<()>;

    /// SQL of a person. Returns how many rows it has changed, as far as that can be seen.
    fn run(&self, what: &str, sql: &str, log: Option<&Log>) -> Result<u64>;

    /// Whether a question in SQL of a person is answered with yes.
    fn holds(&self, query: &str) -> Result<bool>;

    fn hold(&self, view: &View) -> Result<()>;

    /// How many rows are not what each of these needs.
    fn misfits(&self, demands: &[Demand]) -> Result<Vec<u64>>;

    /// Takes such rows out.
    fn remove(&self, demands: &[Demand], log: &Log) -> Result<()>;

    fn merge(&self, merge: &Merge, log: Option<&Log>) -> Result<Merged>;

    /// The number of rows, and something that is the same if their values are.
    fn digest(&self, table: &Name, columns: &[String]) -> Result<(u64, String)>;

    /// The longest time for which others may have waited.
    fn longest(&self) -> Duration;
}

/// Writes down which rows some work changes. Programs change others at the same time, so
/// two backups, one before the work and one after it, could not tell that.
pub struct Log<'a> {
    pub tables: Vec<Logged>,
    /// Gets a backup of these rows as they were, and one as they are then.
    #[allow(clippy::type_complexity, reason = "it is used in one place")]
    pub keep: &'a dyn Fn(&dyn Engine, &dyn Engine) -> Result<()>,
}

#[derive(Clone, Debug)]
pub struct Logged {
    pub table: Name,
    pub key: Vec<String>,
    /// Changes of other columns are of no interest.
    pub columns: Vec<String>,
}

/// What a form needs of the rows that are there.
#[derive(Clone, Debug)]
pub enum Demand {
    Filled {
        table: Name,
        column: String,
    },
    Check {
        table: Name,
        name: String,
        expression: String,
    },
    /// Of rows with the same values, the first one by `key` stays.
    Unique {
        table: Name,
        index: Index,
        key: Vec<String>,
    },
    Target {
        table: Name,
        key: ForeignKey,
    },
    /// A value that has no place in the other form.
    Kept {
        table: Name,
        from: String,
        to: String,
    },
}

impl Demand {
    pub fn table(&self) -> &Name {
        match self {
            Self::Filled { table, .. }
            | Self::Check { table, .. }
            | Self::Unique { table, .. }
            | Self::Target { table, .. }
            | Self::Kept { table, .. } => table,
        }
    }
}

impl fmt::Display for Demand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Filled { table, column } => {
                let column = column.strip_prefix(moves::OWN).unwrap_or(column);
                write!(f, "{table} without {column}")
            }
            Self::Check { table, name, .. } => write!(f, "{table} against {name}"),
            Self::Unique { table, index, .. } => {
                write!(f, "{table} that are there twice for {}", index.name)
            }
            Self::Target { table, key } => {
                write!(f, "{table} whose {} is not there ({})", key.table, key.name)
            }
            Self::Kept { table, from, .. } => {
                write!(f, "{table} with a {from} that does not fit")
            }
        }
    }
}

/// The rows of a table in an archive.
pub struct Memory<'a> {
    pub archive: &'a Archive,
    pub schema: &'a Schema,
    /// What it is called there.
    pub table: Name,
    /// How a row is found: a column here, and the same one there.
    pub key: Vec<(String, String)>,
    /// Columns of the form that is here, and how the archive calls them.
    pub columns: BTreeMap<String, String>,
    /// The same for the form to come.
    pub values: BTreeMap<String, String>,
}

/// Gives back what nobody has touched since a log was written.
pub struct Merge<'a> {
    pub table: Name,
    /// How the rows were in the form to come.
    pub there: Memory<'a>,
    /// How they were right after the last move. Without it, rows only come back.
    pub here: Option<Memory<'a>>,
    pub columns: Vec<Cell>,
    /// Nothing but rows that are not here.
    pub only_rows: bool,
    /// Rows only come back if what they refer to is there, by names of now.
    pub targets: Vec<ForeignKey>,
}

pub enum Merged {
    Rows(u64),
    /// A rule with this name does not allow a row that comes back.
    Forbidden(String),
}

/// What a column is called.
#[derive(Clone, Debug)]
pub struct Cell {
    pub live: String,
    pub there: String,
    pub here: String,
    pub ty: Type,
    pub key: bool,
    /// It is only for rows that come back, and says nothing about the others.
    pub extra: bool,
}

/// What a database says about a step that is being done. It has all that is needed to go
/// on, or to go back.
#[derive(Clone, Debug)]
pub struct Note {
    /// The name of the step, and its text.
    pub step: String,
    pub text: String,
    /// The schema before the step, and after it.
    pub old: Schema,
    pub new: Schema,
    /// It is being undone after it was finished.
    pub back: bool,
    pub stage: Stage,
    /// Only one form is left. What is missing is what nobody waits for.
    pub left: Option<Left>,
    /// The archive from before the step.
    pub before: Option<String>,
    /// How many logs of changed rows there are.
    pub logs: u32,
    /// Something was interrupted while it changed rows, so not all of them are in a log.
    pub torn: bool,
}

/// Which form has stayed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    /// That of the schema before the step.
    Old,
    New,
}

impl Note {
    pub fn parse(text: &str) -> Result<Self> {
        let broken = || {
            let e = err!(
                Conflict,
                "the note that says how far a migration is cannot be read"
            );
            e.with_hint("a newer drain may have written it")
        };
        let all: Json = serde_json::from_str(text).map_err(|_| broken())?;
        let text = |key: &str| all[key].as_str().map(str::to_string);
        let need = |key: &str| text(key).ok_or_else(broken);
        let stage = need("stage")?;
        let stage = Stage::ALL.iter().find(|(_, name)| *name == stage);
        Ok(Self {
            step: need("step")?,
            text: need("text")?,
            old: Schema::parse(&need("old")?).map_err(|_| broken())?,
            new: Schema::parse(&need("new")?).map_err(|_| broken())?,
            back: all["back"].as_bool().ok_or_else(broken)?,
            stage: stage.ok_or_else(broken)?.0,
            left: match text("left").as_deref() {
                None => None,
                Some("old") => Some(Left::Old),
                Some("new") => Some(Left::New),
                Some(_) => return Err(broken()),
            },
            before: text("before"),
            logs: all["logs"].as_u64().unwrap_or(0) as u32,
            torn: all["torn"] == true,
        })
    }

    pub fn the_step(&self) -> Result<crate::schema::steps::Step> {
        crate::schema::steps::Step::parse(&self.step, &self.text, &Default::default())
    }

    /// The move that it is about.
    pub fn as_move(&self, can: &dyn Abilities) -> Result<Move> {
        Move::new(&self.old, &self.new, &self.the_step()?, self.back, can)
    }
}

impl fmt::Display for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let all = json!({
            "drain": env!("CARGO_PKG_VERSION"),
            "step": self.step,
            "stage": self.stage.as_str(),
            "back": self.back,
            "left": self.left.map(|l| match l {
                Left::Old => "old",
                Left::New => "new",
            }),
            "before": self.before,
            "logs": self.logs,
            "torn": self.torn,
            "text": self.text,
            "old": self.old.to_text(),
            "new": self.new.to_text(),
        });
        write!(f, "{all}")
    }
}
