//! Where a database stands between the steps, and the archives that belong to them.

use super::moves::Move;
use super::{Memory, Online, alike};
use crate::archive::data::Role;
use crate::error::{Result, err};
use crate::event::Ctx;
use crate::jobs::{Opened, Shelf};
use crate::schema::derive::{Known, default_path, read_steps};
use crate::schema::drn::Scope;
use crate::schema::git::Tracked;
use crate::schema::steps::{Step, mark};
use crate::schema::{Change, Name, Schema, files, text};
use crate::settings::Settings;
use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

/// The steps of a project, and the schema that they lead to.
pub struct Path {
    pub steps: Vec<Known>,
    scope: Scope,
    last: Schema,
    tracked: Option<Tracked>,
    /// All states that Git knows, by the first letters of their fingerprints.
    history: OnceCell<HashMap<String, Schema>>,
}

/// How many steps a database has gone.
pub struct Place {
    pub at: usize,
    /// What the schema says in another way than the database.
    pub written: Vec<Change>,
}

/// Some differences, for a message.
pub fn told(changes: &[Change]) -> String {
    let name = |c: &Change| match &c.table {
        Some(table) => format!("{} {} of {table} {}", c.kind, c.name, c.what()),
        None => format!("{} {} {}", c.kind, c.name, c.what()),
    };
    let mut all: Vec<String> = changes.iter().take(8).map(name).collect();
    if changes.len() > 8 {
        all.push(format!("and {} more", changes.len() - 8));
    }
    all.join(", ")
}

impl Path {
    pub fn load(settings: &Settings) -> Result<Self> {
        let path = match &settings.schema {
            Some(path) => path.clone(),
            None => default_path()?,
        };
        if !path.exists() {
            let e = err!(NotFound, "{}: there is no such schema", path.display());
            return Err(e.with_hint(
                "run this in the directory of the project, or --schema says where it is",
            ));
        }
        let now = files::parse_at(&path, &files::from_disk(&path)?)?;
        let scope = Scope::of(&now.schema, &now.scopes[0].aliases);
        let dir: PathBuf = match &settings.steps {
            Some(dir) => dir.clone(),
            None => path.with_file_name("steps"),
        };
        let steps = read_steps(&dir, &scope)?;
        let end = now.schema.fingerprint();
        let end = mark(&end);
        if let Some(last) = steps.last().filter(|l| l.step.to != end) {
            let e = err!(
                Conflict,
                "the last step, {}, leads to {}, but the schema is {end}",
                last.step.name,
                last.step.to
            );
            return Err(e.with_hint("drain schema derive-steps writes the step that is missing"));
        }
        Ok(Self {
            steps,
            scope,
            last: now.schema,
            tracked: Tracked::new(&path)?,
            history: OnceCell::new(),
        })
    }

    /// The fingerprint after so many steps, as far as steps have it.
    fn mark_at(&self, at: usize) -> String {
        match at {
            0 => match self.steps.first() {
                Some(first) => first.step.from.clone(),
                None => mark(&self.last.fingerprint()).into(),
            },
            n => self.steps[n - 1].step.to.clone(),
        }
    }

    fn history(&self, ctx: &Ctx) -> Result<&HashMap<String, Schema>> {
        if let Some(known) = self.history.get() {
            return Ok(known);
        }
        let mut all = HashMap::new();
        if let Some(tracked) = &self.tracked {
            for commit in tracked.commits()? {
                ctx.check()?;
                // What cannot be read any more is not what is looked for.
                if let Some(files) = tracked.files(&commit)?
                    && let Ok(read) = files::parse(&files)
                {
                    let key = mark(&read.schema.fingerprint()).to_string();
                    all.entry(key).or_insert(read.schema);
                }
            }
        }
        Ok(self.history.get_or_init(|| all))
    }

    /// The schema after so many steps. That of the database may be just that one.
    pub fn schema_at(&self, at: usize, live: &Schema, ctx: &Ctx) -> Result<Schema> {
        if at == self.steps.len() {
            return Ok(self.last.clone());
        }
        let wanted = self.mark_at(at);
        for known in [live, &Schema::default()] {
            if mark(&known.fingerprint()) == wanted {
                return Ok(known.clone());
            }
        }
        if let Some(found) = self.history(ctx)?.get(&wanted) {
            return Ok(found.clone());
        }
        let e = err!(
            NotFound,
            "the schema {wanted} after {} is neither in Git nor in the database",
            match at {
                0 => "no step",
                n => &self.steps[n - 1].step.name,
            }
        );
        Err(e.with_hint(
            "a clone of Git without its history does not have it: git fetch --unshallow",
        ))
    }

    /// Finds the state that the database is in.
    pub fn place(&self, db: &dyn Online, live: &Schema, ctx: &Ctx) -> Result<Place> {
        let now = live.fingerprint();
        let now = mark(&now);
        let all: Vec<usize> = (0..=self.steps.len())
            .filter(|n| self.mark_at(*n) == now)
            .collect();
        let (mut at, mut written) = (all.last().copied(), Vec::new());
        if at.is_none() {
            // It may only be written in another way than the database prints it.
            let mut best: Option<(usize, Vec<Change>)> = None;
            for n in (0..=self.steps.len()).rev() {
                let Ok(schema) = self.schema_at(n, live, ctx) else {
                    continue;
                };
                let real = alike::changes(&schema, live);
                if real.is_empty() {
                    (at, written) = (Some(n), schema.changes(live));
                    break;
                }
                if best.as_ref().is_none_or(|(_, b)| real.len() < b.len()) {
                    best = Some((n, real));
                }
            }
            if at.is_none() {
                let (n, real) = best.unwrap_or_default();
                let of = match n {
                    _ if self.steps.is_empty() => "the schema".to_string(),
                    0 => "the schema before all steps".into(),
                    n => format!("the schema after {}", self.steps[n - 1].step.name),
                };
                let e = err!(
                    Conflict,
                    "the database is {now}, and no step begins or ends there. What is most like it is {of}, and the database differs in this: {}",
                    told(&real)
                );
                return Err(e.with_hint(
                    "somebody has changed it by hand. Change it back, or bring the schema up to date with drain init … --replace, and derive a step",
                ));
            }
        }
        // States can come again. What is only about rows says itself whether it is done.
        let mut at = at.unwrap_or_default();
        let same = |n: usize| self.steps[n].step.from == self.steps[n].step.to;
        while at > 0 && same(at - 1) {
            at -= 1;
        }
        while at < self.steps.len() && same(at) {
            let step = &self.steps[at].step;
            let Some(done) = section(step, "done") else {
                let e = err!(
                    Conflict,
                    "{} changes nothing in the schema, so nobody can see whether it has run",
                    step.name
                );
                return Err(e.with_hint("write a query below done: that says true or false"));
            };
            if !db
                .holds(done)
                .map_err(|e| e.context(format!("done of {}", step.name)))?
            {
                break;
            }
            at += 1;
        }
        Ok(Place { at, written })
    }

    /// Nothing runs as long as there is a question in it.
    pub fn answered(&self, from: usize) -> Result<()> {
        for known in &self.steps[from..] {
            let open = known.step.open(&self.scope);
            if !open.is_empty() {
                let e = err!(
                    Conflict,
                    "{} has open questions: {}",
                    known.step.name,
                    open.join("; ")
                );
                return Err(e.with_hint(format!("answer them in {}", known.path.display())));
            }
        }
        Ok(())
    }
}

pub fn section<'a>(step: &'a Step, kind: &str) -> Option<&'a str> {
    let found = step.sections.iter().find(|s| s.kind == kind);
    found.map(|s| s.sql.as_str())
}

/// An archive, and how it calls things.
pub struct Kept {
    opened: Opened,
    schema: Schema,
    /// Both forms are in it, as far as this move goes. Otherwise only one of them.
    both: Option<Move>,
}

/// One of the two forms of a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Old,
    New,
}

/// A table in an archive, and its columns by the names of one form.
pub type Called = (Name, BTreeMap<String, String>);

impl Kept {
    pub fn open(shelf: &Shelf, label: &str, db: &dyn Online, settings: &Settings) -> Result<Self> {
        let opened = shelf.open(label, settings)?;
        let schema = Schema::parse(&opened.archive.schema()?)?;
        let both = match note_in(&schema)? {
            Some(note) => Some(note.as_move(db)?),
            None => None,
        };
        Ok(Self {
            opened,
            schema,
            both,
        })
    }

    /// The names of a table of a form, as the archive has them.
    pub fn called(&self, form: Form, table: &Name) -> Option<Called> {
        let same = |name: &Name| -> Option<Called> {
            let columns = self.schema.table(name)?.columns.iter();
            let columns = columns.map(|c| (c.name.clone(), c.name.clone()));
            Some((name.clone(), columns.collect()))
        };
        let Some(m) = &self.both else {
            return same(table);
        };
        // The form that the move of this archive has begun with.
        let first = (form == Form::Old) != m.back;
        let mut moved = m.tables.iter();
        let found = moved.find(|t| table == if first { &t.from } else { &t.to });
        let Some(t) = found else {
            return same(table);
        };
        let here = self.schema.table(&t.to)?;
        let pairs = t.links.iter().filter_map(|l| match first {
            true => l.from.clone().map(|c| (c.clone(), c)),
            false => l.to.clone().map(|c| (c, l.beside.clone())),
        });
        let pairs = pairs.filter(|(_, c)| here.column(c).is_some());
        Some((t.to.clone(), pairs.collect()))
    }

    /// A log only has the tables that were changed.
    pub fn has_rows(&self, table: &Name) -> bool {
        let mut tables = self.opened.archive.index().tables.iter();
        tables.any(|t| t.name == *table && t.role == Role::Rows && t.rows() > 0)
    }

    /// The rows of a table. `here` is the form that the database has now.
    pub fn memory(
        &self,
        (here, now): (Form, &Name),
        (to_come, later): (Form, &Name),
        key: &[String],
    ) -> Option<Memory<'_>> {
        let (table, columns) = self.called(here, now).unwrap_or_default();
        let (other, values) = self.called(to_come, later)?;
        let columns = if table == other {
            columns
        } else {
            BTreeMap::new()
        };
        let key = key
            .iter()
            .map(|c| Some((c.clone(), columns.get(c).or_else(|| values.get(c))?.clone())))
            .collect::<Option<Vec<_>>>()?;
        Some(Memory {
            archive: &self.opened.archive,
            schema: &self.schema,
            table: other,
            key,
            columns,
            values,
        })
    }
}

fn note_in(schema: &Schema) -> Result<Option<super::Note>> {
    let found = schema.functions.iter().find(|f| f.name.name == NOTE);
    let Some(f) = found else {
        return Ok(None);
    };
    let list = text::solid(&f.definition);
    let body = list.iter().rev().find(|t| t.kind == text::Kind::Text);
    let body = body.map(|t| t.text).unwrap_or_default();
    // Between dollars, whatever is between these.
    let tag = body
        .get(1..)
        .and_then(|b| b.find('$'))
        .map_or(0, |at| at + 2);
    let inside = body.get(tag..body.len().saturating_sub(tag));
    super::Note::parse(&note_text(inside.unwrap_or_default())?).map(Some)
}

/// The text that the function with the note returns: it is `SELECT '…'`.
pub fn note_text(body: &str) -> Result<String> {
    let list = text::solid(body);
    let literal = match list.as_slice() {
        [select, literal] if select.is("select") => text::value_of(literal.text),
        _ => None,
    };
    literal.ok_or_else(|| err!(Corrupt, "the note about a migration cannot be read"))
}

/// What the note is called, in databases that keep it as a function.
pub const NOTE: &str = "drain_migration";
