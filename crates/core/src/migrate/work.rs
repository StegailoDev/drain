//! What the commands do: forward, back, to the end, and all of it as a rehearsal.

use super::moves::{How, Move, OWN};
use super::plan::{self, Change, Rule, Stage, Task, begin, end, is_own, strange};
use super::state::{Called, Form, Kept, Path, section, told};
use super::{Cell, Demand, Left, Log, Logged, Merge, Merged, Note, Online, alike};
use crate::archive::part::means;
use crate::engine::{self, Engine};
use crate::error::{Result, bail, err};
use crate::event::Ctx;
use crate::jobs::{self, Shelf};
use crate::schema::drn::Scope;
use crate::schema::steps::Step;
use crate::schema::text::{all_names, names, quote};
use crate::schema::*;
use crate::settings::{Secret, Settings};
use crate::source::Source;
use crate::sys::TempDir;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::{Duration, Instant};

/// What [`migrate`](crate::migrate), [`finish`](crate::finish) and
/// [`rollback`](crate::rollback) have done.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct Migrated {
    /// The database, without its password.
    pub database: String,
    /// The steps that were gone, in this order. In a dry run, those that would be.
    pub steps: Vec<Gone>,
    /// The step of which both forms are there now. [`finish`](crate::finish) removes the
    /// one that is not needed any more.
    pub waiting: Option<String>,
    /// How many steps come after where the database is now.
    pub open: usize,
    /// The backups that were made, by their names.
    pub archives: Vec<String>,
    /// The longest time for which a program may have had to wait.
    pub longest: Duration,
    pub elapsed: Duration,
}

/// A step, and what was done with it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Gone {
    pub name: String,
    /// It was undone.
    pub back: bool,
    /// Only one form is there any more.
    pub finished: bool,
    /// Columns and tables that went with that, as in `books.price`.
    pub dropped: Vec<String>,
}

/// What [`rehearse`](crate::rehearse) has found.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct Rehearsed {
    /// The archive whose data it was.
    pub archive: String,
    pub forward: Migrated,
    pub back: Migrated,
    /// What was compared after the way there and back.
    pub tables: usize,
    pub rows: u64,
    /// What was not the same any more.
    pub different: Vec<String>,
    pub elapsed: Duration,
}

impl Rehearsed {
    pub fn is_same(&self) -> bool {
        self.different.is_empty()
    }
}

/// Where a move ends up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    /// The form that it leads to stays.
    On,
    /// The form that it began with stays.
    Undone,
}

struct Job<'a> {
    db: &'a dyn Online,
    settings: &'a Settings,
    ctx: &'a Ctx,
    source: &'a Source,
    /// Steps of the project, if they were needed.
    path: std::cell::OnceCell<Path>,
    report: Migrated,
}

fn source_of(settings: &Settings) -> Result<Source> {
    let from = settings.from.as_ref();
    let from = from.ok_or_else(|| err!(Usage, "say which database: from"))?;
    Source::parse(from.expose())?.ok_or_else(|| err!(Usage, "from is no database"))
}

/// Connects, and keeps others from doing the same meanwhile.
fn with<T>(settings: &Settings, ctx: &Ctx, work: impl FnOnce(&mut Job) -> Result<T>) -> Result<T> {
    let source = source_of(settings)?;
    let plain = Settings {
        format: None,
        ..settings.clone()
    };
    engine::supports(source.kind, &plain, &["tools", "ssh", "container", "jobs"])?;
    let engine: Box<dyn Engine> = engine::open(&source, &plain, false, ctx)?;
    let db = engine.online()?;
    let mut job = Job {
        db: &*db,
        settings,
        ctx,
        source: &source,
        path: std::cell::OnceCell::new(),
        report: Migrated {
            database: source.to_string(),
            ..Migrated::default()
        },
    };
    let done = work(&mut job);
    if done.is_err() && !settings.dry_run {
        // Whoever reads the error wants to know in which state the database is.
        if let Ok(Some(note)) = db.note() {
            ctx.info(format!(
                "{}: programs of the version before still work. The same command goes on, and drain rollback goes back",
                note.step
            ));
        }
    }
    done
}

pub fn migrate(settings: &Settings, ctx: &Ctx) -> Result<Migrated> {
    with(settings, ctx, |job| {
        job.place()?;
        job.forward()?;
        job.done()
    })
}

pub fn finish(settings: &Settings, ctx: &Ctx) -> Result<Migrated> {
    with(settings, ctx, |job| {
        let Some(mut note) = job.db.note()? else {
            let e = err!(
                Conflict,
                "no step is waiting for its end: only one form is there"
            );
            return Err(e.with_hint("drain migrate does the next one"));
        };
        job.told(&note);
        if note.left.is_none() && note.stage < Stage::Both {
            let e = err!(
                Conflict,
                "{} is not complete yet, so its old form is still needed",
                note.step
            );
            return Err(e.with_hint(match note.back {
                true => "drain rollback goes on with it",
                false => "drain migrate goes on with it",
            }));
        }
        job.leave(&mut note, Way::On)?;
        job.done()
    })
}

pub fn rollback(settings: &Settings, ctx: &Ctx) -> Result<Migrated> {
    with(settings, ctx, |job| {
        job.back(None)?;
        job.done()
    })
}

impl Job<'_> {
    fn path(&self) -> Result<&Path> {
        if let Some(path) = self.path.get() {
            return Ok(path);
        }
        let path = Path::load(self.settings)?;
        Ok(self.path.get_or_init(|| path))
    }

    fn live(&self) -> Result<Schema> {
        Ok(self.db.found()?.schema)
    }

    /// The first place, which is the one that archives are read from.
    fn place(&self) -> Result<&Secret> {
        let first = self.settings.to.first();
        first.ok_or_else(|| {
            let e = err!(Usage, "say where the backup goes: to");
            e.with_hint("as in drain migrate DATABASE s3://backups/shop, or a directory")
        })
    }

    fn told(&self, note: &Note) {
        self.ctx.info(match note.back {
            true => format!("{}: the way back", note.step),
            false => note.step.clone(),
        });
    }

    fn done(&mut self) -> Result<Migrated> {
        let mut report = std::mem::take(&mut self.report);
        report.longest = self.db.longest();
        report.elapsed = self.ctx.elapsed();
        if let Some(note) = self.db.note()? {
            report.waiting = Some(note.step);
        }
        if let Some(path) = self.path.get() {
            report.open = match &report.waiting {
                Some(name) => {
                    let at = path.steps.iter().position(|k| k.step.name == *name);
                    path.steps.len() - at.map_or(0, |at| at + 1)
                }
                None => {
                    let place = path.place(self.db, &self.live()?, self.ctx)?;
                    path.steps.len() - place.at
                }
            };
        }
        Ok(report)
    }

    // --------------------------------------------------------------------- forward

    fn forward(&mut self) -> Result<()> {
        if let Some(mut note) = self.db.note()? {
            self.told(&note);
            if self.settings.dry_run {
                return self.would(&note);
            }
            if note.back && note.left.is_none() {
                // The old form was on its way, but is not wanted any more.
                self.leave(&mut note, Way::Undone)?;
            } else if note.left.is_some() {
                self.leave(&mut note, Way::On)?;
            } else if note.stage < Stage::Both {
                self.go(&mut note)?;
                if !self.may_leave(&mut note)? {
                    return Ok(());
                }
            } else if self.settings.finish {
                self.leave(&mut note, Way::On)?;
            } else {
                self.ctx
                    .info(format!("{} is done, and waits for drain finish", note.step));
                return Ok(());
            }
        }
        loop {
            self.ctx.check()?;
            let live = self.live()?;
            let path = self.path()?;
            let place = path.place(self.db, &live, self.ctx)?;
            if place.at == path.steps.len() {
                if !place.written.is_empty() {
                    self.ctx.info(format!(
                        "the database prints this in another way than the schema has it: {}",
                        told(&place.written)
                    ));
                }
                return Ok(());
            }
            path.answered(place.at)?;
            let old = path.schema_at(place.at, &live, self.ctx)?;
            let new = path.schema_at(place.at + 1, &live, self.ctx)?;
            let step = &path.steps[place.at].step;
            let mut note = Note {
                step: step.name.clone(),
                text: step.print(&Scope::default()),
                old: as_printed(old, &live),
                new: as_printed(new, &live),
                back: false,
                stage: Stage::Begun,
                left: None,
                before: None,
                logs: 0,
                torn: false,
            };
            let m = note.as_move(self.db)?;
            dropped(step, &m)?;
            for column in plan::may_lose(&m) {
                self.ctx.warn(format!(
                    "{}: {column} can hold several values, and the old column only one. If an old program changes that one, the others are lost",
                    step.name
                ));
            }
            let keyless = plan::keyless(&m);
            if !keyless.is_empty() {
                self.ctx.warn(format!(
                    "{}: {} cannot get old values back, as the table has no primary key. Only down can say what rows get after a rollback",
                    step.name,
                    keyless.join(", ")
                ));
            }
            self.told(&note);
            self.keeps_type(&note, &m);
            if self.settings.dry_run {
                let names = path.steps[place.at..].iter();
                let names = names.map(|k| Gone {
                    name: k.step.name.clone(),
                    back: false,
                    finished: false,
                    dropped: Vec::new(),
                });
                self.report.steps = names.collect();
                return Ok(());
            }
            if self.report.archives.is_empty() || changes_rows(&m) {
                note.before = Some(self.backup(&note, "before", &[])?);
            }
            self.db.set_note(Some(&note))?;
            self.go(&mut note)?;
            if !self.may_leave(&mut note)? {
                return Ok(());
            }
        }
    }

    /// Two columns cannot have the same name, so programs see one type and then the other.
    fn keeps_type(&self, note: &Note, m: &Move) {
        if self.settings.finish {
            return;
        }
        for t in &m.tables {
            for l in t.links.iter().filter(|l| l.is_pair()) {
                let (Some(from), Some(to)) = (&l.from, &l.to) else {
                    continue;
                };
                if from == to {
                    self.ctx.warn(format!(
                        "{}: {}.{to} keeps its type until drain finish, as it also keeps its name: programs have to get along with both",
                        note.step, t.to
                    ));
                }
            }
        }
    }

    fn would(&mut self, note: &Note) -> Result<()> {
        self.report.steps.push(Gone {
            name: note.step.clone(),
            back: note.back,
            finished: note.stage == Stage::Both,
            dropped: Vec::new(),
        });
        Ok(())
    }

    /// Ends the step if nobody would notice, or if that is what was asked for.
    fn may_leave(&mut self, note: &mut Note) -> Result<bool> {
        let m = note.as_move(self.db)?;
        let silent = end(&m, &self.live()?, false)?.is_silent();
        if silent || self.settings.finish {
            self.leave(note, Way::On)?;
            return Ok(true);
        }
        self.report.steps.push(Gone {
            name: note.step.clone(),
            back: note.back,
            finished: false,
            dropped: Vec::new(),
        });
        Ok(false)
    }

    /// Makes an archive of the database as it is.
    fn backup(&mut self, note: &Note, kind: &str, tables: &[Name]) -> Result<String> {
        self.place()?;
        let settings = Settings {
            format: Some("drain".into()),
            incremental: false,
            step: Some(label(&note.the_step()?, kind)),
            tables: tables.iter().map(Name::to_string).collect(),
            // The rules are for the other backups.
            keep: Default::default(),
            ..self.settings.clone()
        };
        self.ctx.info(format!("{}: a backup ({kind})", note.step));
        let name = self.told_of(jobs::backup(&settings, self.ctx)?);
        self.report.archives.push(name.clone());
        Ok(name)
    }

    fn told_of(&self, made: jobs::Backup) -> String {
        for place in made.places.iter().filter(|p| p.error.is_some()) {
            if let Some(e) = &place.error {
                self.ctx
                    .warn(format!("there is no backup at {}: {e}", place.place));
            }
        }
        made.run.label()
    }

    /// Does work, and stores which rows it has changed: how they were, and how they are
    /// then. Without the second kind, only what has gone is of interest.
    fn logged<T>(
        &mut self,
        note: &mut Note,
        tables: Vec<Logged>,
        kinds: (String, Option<String>),
        work: impl FnOnce(&dyn Online, Option<&Log>) -> Result<T>,
    ) -> Result<T> {
        if tables.is_empty() {
            return work(self.db, None);
        }
        self.place()?;
        let before = note.torn;
        note.torn = true;
        self.db.set_note(Some(note))?;
        let step = note.the_step()?;
        let names = std::cell::RefCell::new(Vec::new());
        let store = |engine: &dyn Engine, kind: &str| -> Result<()> {
            let settings = Settings {
                format: Some("drain".into()),
                incremental: false,
                jobs: 1,
                step: Some(label(&step, kind)),
                keep: Default::default(),
                ..self.settings.clone()
            };
            let made = jobs::backup_of(engine, self.source, &settings, self.ctx)?;
            names.borrow_mut().push(self.told_of(made));
            Ok(())
        };
        let keep = |was: &dyn Engine, is: &dyn Engine| {
            store(was, &kinds.0)?;
            kinds.1.iter().try_for_each(|kind| store(is, kind))
        };
        let log = Log {
            tables,
            keep: &keep,
        };
        let done = work(self.db, Some(&log))?;
        let names = names.into_inner();
        note.torn = before;
        note.logs += u32::from(!names.is_empty());
        self.report.archives.extend(names);
        self.db.set_note(Some(note))?;
        Ok(done)
    }

    /// The kinds of the next log. The backup from before the step tells to which time it
    /// belongs, as a step can be undone and done again.
    fn kinds(note: &Note) -> (String, Option<String>) {
        let before = note.before.as_deref().unwrap_or_default();
        let kind = |what: &str| format!("{what}:{before}:{}", note.logs);
        (kind("was"), Some(kind("is")))
    }

    /// The tables of the form before the step that this SQL is about, and those that
    /// follow them by themselves.
    fn tables_of(&self, m: &Move, sql: &str) -> Vec<Logged> {
        let called = |t: &Table| m.tables.iter().find(|x| x.from == t.name);
        let forms = [&m.from, &m.to];
        // What counts on for new rows, like a sequence, is never set back.
        let columns = forms
            .iter()
            .flat_map(|s| &s.tables)
            .flat_map(|t| &t.columns);
        let defaults = columns.filter_map(|c| c.default.as_ref());
        let mut read: HashSet<String> = defaults
            .flat_map(|v| names(&crate::schema::sql::value_sql(v)))
            .collect();
        let mut words: HashSet<String> = HashSet::new();
        let mut texts = vec![all_names(sql)];
        // Functions that it calls, and triggers of the tables, can change other tables.
        while let Some(more) = texts.pop() {
            words.extend(more);
            let functions = forms.iter().flat_map(|s| &s.functions);
            for f in functions.filter(|f| words.contains(&f.name.name)) {
                if read.insert(f.name.name.clone()) {
                    texts.push(all_names(&f.definition));
                }
            }
            for t in forms.iter().flat_map(|s| &s.triggers) {
                if words.contains(&t.on.name) && read.insert(format!("{} {}", t.on, t.name)) {
                    texts.push(names(&t.definition));
                }
            }
        }
        let mut named: Vec<&Table> = m.from.tables.iter().collect();
        named.retain(|t| {
            let other = called(t).is_some_and(|x| words.contains(&x.to.name));
            other || words.contains(&t.name.name)
        });
        loop {
            let moves = |k: &ForeignKey| {
                let still = |a| matches!(a, Action::NoAction | Action::Restrict);
                !still(k.on_delete) || !still(k.on_update)
            };
            let more = m.from.tables.iter().find(|t| {
                let to = |k: &ForeignKey| moves(k) && named.iter().any(|n| n.name == k.table);
                !named.iter().any(|n| n.name == t.name) && t.foreign_keys.iter().any(to)
            });
            let Some(more) = more else { break };
            named.push(more);
        }
        named
            .into_iter()
            .filter_map(|t| logged_table(t, m))
            .collect()
    }

    /// SQL of the step. If it says when it is complete, it may do a part at a time.
    fn sql_of_step(&mut self, note: &mut Note, m: &Move, what: &str, sql: &str) -> Result<()> {
        let step = note.the_step()?;
        let done = section(&step, "done").filter(|_| what == "run");
        let tables = match section(&step, "undo") {
            Some(_) => Vec::new(),
            None => self.tables_of(m, sql),
        };
        if tables.is_empty() && section(&step, "undo").is_none() && !note.back {
            let old = m.from.tables.iter().filter(|t| t.primary_key.is_none());
            let words = all_names(sql);
            for t in old.filter(|t| words.contains(&t.name.name)) {
                self.ctx.warn(format!(
                    "{}: what {what} changes in {} cannot be undone, as it has no primary key and the step has no undo",
                    note.step, t.name
                ));
            }
        }
        let mut idle = 0;
        for round in 1u64.. {
            self.ctx.info(match round {
                1 => what.to_string(),
                _ => format!("{what}, part {round}"),
            });
            let kinds = Self::kinds(note);
            let work = |db: &dyn Online, log: Option<&Log>| db.run(what, sql, log);
            let n = self.logged(note, tables.clone(), kinds, work)?;
            let Some(done) = done else { return Ok(()) };
            if self.db.holds(done)? {
                return Ok(());
            }
            idle = if n == 0 { idle + 1 } else { 0 };
            if idle == 2 {
                let e = err!(
                    Conflict,
                    "{}: {what} changes nothing any more, but done still says no",
                    note.step
                );
                return Err(e.with_hint("one of the two has a mistake"));
            }
        }
        Ok(())
    }

    fn shelf(&self) -> Result<Shelf> {
        Shelf::new(self.place()?.expose(), self.settings, self.ctx)
    }

    /// The newest archive of a kind that belongs to a step. `None` is no mistake: most
    /// steps have never been undone.
    fn archive(&self, note: &Note, kind: &str) -> Result<Option<(String, Kept)>> {
        if self.settings.to.is_empty() {
            return Ok(None);
        }
        let shelf = self.shelf()?;
        let wanted = label(&note.the_step()?, kind);
        let found = shelf.of_step(&self.source.to_string(), &wanted);
        let Some((name, _)) = found.into_iter().find(|(_, rest)| rest.is_empty()) else {
            return Ok(None);
        };
        let kept = Kept::open(&shelf, &name, self.db, self.settings)?;
        Ok(Some((name, kept)))
    }

    /// The backup from before the step, which tells its logs from those of other times.
    fn before(&self, note: &Note) -> Result<Option<String>> {
        if let (Some(before), false) = (&note.before, note.back) {
            return Ok(Some(before.clone()));
        }
        let wanted = label(&note.the_step()?, "before");
        let found = self.shelf()?.of_step(&self.source.to_string(), &wanted);
        Ok(found.into_iter().next().map(|(name, _)| name))
    }

    /// What the step has changed, the last of it first: how the rows were, and how they
    /// were right after that.
    fn logs(&self, note: &Note) -> Result<Vec<(Kept, Kept)>> {
        match self.before(note)? {
            Some(before) => self.pairs(note, "was", "is", &before),
            None => Ok(Vec::new()),
        }
    }

    /// Two archives for each piece of work: before it, and after it.
    fn pairs(&self, note: &Note, was: &str, is: &str, before: &str) -> Result<Vec<(Kept, Kept)>> {
        let shelf = self.shelf()?;
        let (step, source) = (note.the_step()?, self.source.to_string());
        let all = |what: &str| -> BTreeMap<u32, String> {
            let found = shelf.of_step(&source, &label(&step, &format!("{what}:{before}:")));
            let found = found.into_iter();
            found
                .filter_map(|(name, n)| Some((n.parse().ok()?, name)))
                .collect()
        };
        let (was, is) = (all(was), all(is));
        let mut out = Vec::new();
        for (n, was) in was.iter().rev() {
            if let Some(is) = is.get(n) {
                let open = |name: &str| Kept::open(&shelf, name, self.db, self.settings);
                out.push((open(was)?, open(is)?));
            }
        }
        Ok(out)
    }

    /// Puts the form to come next to the one that is there.
    fn go(&mut self, note: &mut Note) -> Result<()> {
        let mut m = note.as_move(self.db)?;
        let live = self.live()?;
        unchanged(note, &m, &live)?;
        let here = if note.back { Left::New } else { Left::Old };
        let left = match note.stage < Stage::Filled {
            true => self.archive(note, here.leave())?,
            false => None,
        };
        m.remembers = left.is_some();
        if let (Some(undo), true) = (&m.undo, note.stage < Stage::Filled) {
            self.ctx.info(format!("{}: undo", note.step));
            self.db.run("undo", undo, None)?;
        }
        let forms = if note.back {
            (Form::New, Form::Old)
        } else {
            (Form::Old, Form::New)
        };
        let key_of = |table: &Name| -> Vec<String> {
            let table = m.from.table(table);
            let key = table.and_then(|t| t.primary_key.as_ref());
            key.map(|k| k.columns.clone()).unwrap_or_default()
        };
        let mut made = note.stage >= Stage::Filled;
        for task in begin(&m, &live, Some(note.stage), self.db)? {
            self.ctx.check()?;
            let filled = matches!(task, Task::Reached(Stage::Filled));
            if !made && (filled || matches!(task, Task::Fill(_) | Task::Bring(_))) {
                self.redo(note, &m, true)?;
                made = true;
            }
            if filled {
                self.redo(note, &m, false)?;
            }
            match task {
                Task::Fill(fill) => {
                    let Some(t) = m.tables.iter().find(|t| t.to == fill.table) else {
                        continue;
                    };
                    let key = key_of(&t.from);
                    let memory = left.as_ref().filter(|_| !key.is_empty());
                    let memory = memory
                        .and_then(|(_, k)| k.memory((forms.0, &t.from), (forms.1, &t.to), &key));
                    let lost = fill.columns.iter().filter(|c| {
                        let known = memory.as_ref();
                        matches!(c.value, plan::Given::Nothing)
                            && known.is_none_or(|m| !m.values.contains_key(&c.name))
                    });
                    let lost: Vec<&str> = lost.map(|c| c.name.as_str()).collect();
                    if note.back && !lost.is_empty() {
                        self.ctx.warn(format!(
                            "{}: {} stay empty in the rows that are there, as no archive has them and the step has no down",
                            t.to,
                            lost.join(", ")
                        ));
                    }
                    // A new column that nobody has a value for is empty by itself.
                    if memory.is_none() && fill.columns.iter().all(|c| c.is_nothing()) {
                        continue;
                    }
                    self.ctx.info(format!("filling {}", fill.table));
                    // Only an answer for some rows changes what the other form sees too.
                    let changes = t.links.iter().any(|l| l.misfit.is_some());
                    let old = m.from.table(&t.from).filter(|_| changes && !note.back);
                    let tables = old.and_then(|o| logged_table(o, &m)).into_iter().collect();
                    let kinds = Self::kinds(note);
                    self.logged(note, tables, kinds, |db, log| {
                        db.fill(&fill, memory.as_ref(), log)
                    })?;
                }
                Task::Bring(name) => {
                    let memory = left
                        .as_ref()
                        .and_then(|(_, k)| k.memory((forms.0, &name), (forms.1, &name), &[]));
                    match memory {
                        Some(memory) => self.db.bring(&memory, &name)?,
                        None if note.back => self.ctx.warn(format!(
                            "{name} comes back without rows, as no archive has them"
                        )),
                        None => {}
                    }
                }
                Task::Reached(stage) => {
                    note.stage = stage;
                    self.db.set_note(Some(note))?;
                }
                Task::Run { sql, after } => {
                    let what = if after { "run after" } else { "run" };
                    self.sql_of_step(note, &m, what, &sql)?;
                }
                other => self.task(other)?,
            }
        }
        if note.back {
            self.restore_untouched(note, &m, Way::On)?;
        }
        Ok(())
    }

    fn task(&self, task: Task) -> Result<()> {
        match task {
            Task::Short(changes) => {
                let what = what(&changes);
                self.db.short(&what, &changes, None)
            }
            Task::Word { of, word, before } => self.db.word(&of, &word, before.as_deref()),
            Task::Build {
                table,
                index,
                early,
            } => {
                self.ctx
                    .info(format!("the index {} of {table}", index.name));
                if self.db.build(&table, &index)? || early {
                    return Ok(());
                }
                let e = err!(
                    Conflict,
                    "{table} has rows with the same values, which {} does not allow",
                    index.name.strip_prefix(OWN).unwrap_or(&index.name)
                );
                Err(e.with_hint("change these rows, or let the step do it below run:"))
            }
            Task::Prove { table, rule } => self.db.prove(&table, &rule),
            Task::Hold(view) => self.db.hold(&view),
            Task::Fill(fill) => self.db.fill(&fill, None, None).map(drop),
            Task::Run { .. } | Task::Bring(_) | Task::Reached(_) => Ok(()),
        }
    }

    // ------------------------------------------------------------------------- end

    /// Leaves only one form, and then the step is over.
    fn leave(&mut self, note: &mut Note, way: Way) -> Result<()> {
        let m = note.as_move(self.db)?;
        // Of the schema before the step, and after it.
        let stays = note.left.unwrap_or(match (note.back, way) {
            (false, Way::On) | (true, Way::Undone) => Left::New,
            _ => Left::Old,
        });
        let mut gone = Vec::new();
        if note.left.is_none() {
            if way == Way::On
                && note.stage == Stage::Both
                && let Some(run) = &m.run
            {
                // The version before has gone on writing what only the step makes right.
                self.sql_of_step(note, &m, "run", run)?;
            }
            if way == Way::Undone && note.stage == Stage::Both {
                self.undo(note, &m)?;
            }
            gone = self.switch(note, &m, way, stays)?;
        }
        self.tidy(note, stays)?;
        self.db.set_note(None)?;
        let wanted = match stays {
            Left::Old => &note.old,
            Left::New => &note.new,
        };
        let odd = alike::changes(wanted, &self.live()?);
        if !odd.is_empty() {
            self.ctx.warn(format!(
                "{}: the database is not quite what the schema says: {}",
                note.step,
                told(&odd)
            ));
        }
        self.report.steps.push(Gone {
            name: note.step.clone(),
            back: stays == Left::Old,
            finished: true,
            dropped: gone,
        });
        Ok(())
    }

    /// Takes back what SQL of the step has done, while both forms are there.
    fn undo(&mut self, note: &mut Note, m: &Move) -> Result<()> {
        let step = note.the_step()?;
        if let Some(undo) = section(&step, "undo").filter(|_| !note.back) {
            self.ctx.info(format!("{}: undo", note.step));
            return self.db.run("undo", undo, None).map(drop);
        }
        self.restore_untouched(note, m, Way::Undone)
    }

    /// Everything that is only needed for one moment, and what has to be done before.
    fn switch(&mut self, note: &mut Note, m: &Move, way: Way, stays: Left) -> Result<Vec<String>> {
        let undone = way == Way::Undone;
        let live = self.live()?;
        unchanged(note, m, &live)?;
        let mut plan = end(m, &live, undone)?;
        let demands = demands(m, &plan.before, &live, undone);
        let counts = self.db.misfits(&demands)?;
        let wrong: Vec<String> = demands
            .iter()
            .zip(&counts)
            .filter(|(_, n)| **n > 0)
            .map(|(d, n)| rows_of(*n, d))
            .collect();
        let aside = !wrong.is_empty();
        if aside && !self.settings.set_aside {
            let e = err!(
                Conflict,
                "{}: not all rows fit: {}",
                note.step,
                wrong.join("; ")
            );
            return Err(e.with_hint(
                "change these rows, or write into the step what they get, with up or down. Or add --set-aside: then they go into the backup, and come back with the other form",
            ));
        }
        let gone: Vec<String> = plan
            .gone
            .iter()
            .map(|(table, column)| match column {
                Some(column) => format!("{table}.{column}"),
                None => table.to_string(),
            })
            .collect();
        // As long as the new form was not complete, nobody has used it.
        let used = note.stage == Stage::Both;
        // If rows were taken out once, the next archive says that this is over.
        let once = self.archive(note, stays.aside())?.is_some();
        if used && (!gone.is_empty() || aside || once) {
            self.backup(note, stays.leave(), &[])?;
        }
        if aside {
            self.ctx.warn(format!(
                "taken out, and only in the backup now: {}",
                wrong.join("; ")
            ));
            let mut all = demands;
            all.extend(targets(m, &live, undone));
            // Everything that they have is what has to come back one day.
            let goes = if stays == Left::Old {
                &note.new
            } else {
                &note.old
            };
            let words: Vec<String> = all.iter().map(|d| quote(&d.table().name)).collect();
            let m = Move::new(goes, goes, &Step::default(), false, self.db)?;
            let mut tables = self.tables_of(&m, &words.join(" "));
            for t in &mut tables {
                let live = live.table(&t.table);
                t.columns = live
                    .iter()
                    .flat_map(|t| &t.columns)
                    .map(|c| c.name.clone())
                    .collect();
            }
            let kinds = (stays.aside().to_string(), None);
            self.logged(note, tables, kinds, |db, log| match log {
                Some(log) => db.remove(&all, log),
                None => Err(err!(
                    Conflict,
                    "{}: these rows have no primary key, so they could not come back",
                    wrong.join("; ")
                )),
            })?;
        }
        if !plan.before.is_empty() {
            for task in std::mem::take(&mut plan.before) {
                self.ctx.check()?;
                self.task(task)?;
            }
            plan = end(m, &self.live()?, undone)?;
            if !plan.before.is_empty() {
                bail!(
                    Conflict,
                    "{}: the database has changed meanwhile, so run the same command again",
                    note.step
                );
            }
        }
        note.left = Some(stays);
        self.ctx.info(format!("{}: one form is left", note.step));
        self.db.short(&note.step, &plan.switch, Some(note))?;
        Ok(gone)
    }

    /// What nobody waits for any more.
    fn tidy(&mut self, note: &Note, stays: Left) -> Result<()> {
        let goal = match stays {
            Left::Old => note.old.clone(),
            Left::New => note.new.clone(),
        };
        let live = self.live()?;
        for g in &goal.tables {
            if live
                .table(&g.name)
                .is_some_and(|l| l.unlogged != g.unlogged)
            {
                let (table, logged) = (g.name.clone(), !g.unlogged);
                self.db.short(
                    &g.name.to_string(),
                    &[Change::Logged { table, logged }],
                    None,
                )?;
            }
        }
        // A type that cannot get narrower in its place.
        let wider = |g: &Table| {
            let live = live.table(&g.name);
            let other = |c: &Column| {
                live.and_then(|l| l.column(&c.name))
                    .is_some_and(|l| l.ty != c.ty)
            };
            g.columns.iter().any(other)
        };
        let own = live
            .tables
            .iter()
            .flat_map(|t| &t.columns)
            .any(|c| is_own(&c.name));
        if own || goal.tables.iter().any(wider) {
            self.narrow(note, &goal)?;
        }
        for v in goal.views.iter().filter(|v| v.materialized) {
            if !live.views.iter().any(|l| l.name == v.name) {
                self.db.hold(v)?;
            }
        }
        self.bring_back(note, &goal, stays)
    }

    fn narrow(&mut self, note: &Note, goal: &Schema) -> Result<()> {
        let mut live = self.live()?;
        for t in &mut live.tables {
            t.columns.retain(|c| !is_own(&c.name));
        }
        live.triggers.retain(|t| !is_own(&t.name));
        live.functions.retain(|f| !is_own(&f.name.name));
        let step = Step::default();
        let m = Move::new(&live, goal, &step, false, self.db)?;
        dropped(&step, &m)?;
        for task in begin(&m, &self.live()?, None, self.db)? {
            self.ctx.check()?;
            self.task(task)?;
        }
        let plan = end(&m, &self.live()?, false)?;
        let demands = demands(&m, &plan.before, &self.live()?, false);
        let counts = self.db.misfits(&demands)?;
        if let Some((d, n)) = demands.iter().zip(&counts).find(|(_, n)| **n > 0) {
            let e = err!(
                Conflict,
                "{}: not all rows fit: {}",
                note.step,
                rows_of(*n, d)
            );
            return Err(e.with_hint("change them, and run the same command again"));
        }
        for task in plan.before {
            self.task(task)?;
        }
        let plan = end(&m, &self.live()?, false)?;
        self.db.short(&note.step, &plan.switch, None)
    }

    /// Rows that had no place in the form that is gone now.
    fn bring_back(&mut self, note: &Note, goal: &Schema, stays: Left) -> Result<()> {
        let last = stays.other();
        let Some((name, aside)) = self.archive(note, last.aside())? else {
            return Ok(());
        };
        let Some((whole, _)) = self.archive(note, last.leave())? else {
            return Ok(());
        };
        // One with everything that is newer is from another time, when all rows fitted.
        let time = |name: &str| name.rsplit('-').next().map(str::to_string);
        if time(&whole) > time(&name) {
            return Ok(());
        }
        let form = if stays == Left::Old {
            Form::Old
        } else {
            Form::New
        };
        for t in &goal.tables {
            let Some(merge) = merge(t, &t.name, None, &aside, None, form) else {
                continue;
            };
            let n = self.give_back(&merge, t, None)?;
            if n > 0 {
                self.ctx
                    .info(format!("{}: {n} rows are back, from {name}", t.name));
            }
        }
        Ok(())
    }

    /// Gives rows back what SQL of the step has changed, if nobody else has since.
    fn restore_untouched(&mut self, note: &mut Note, m: &Move, way: Way) -> Result<()> {
        let step = note.the_step()?;
        let forward = Move::new(&note.old, &note.new, &step, false, self.db)?;
        if !changes_rows(&forward) || section(&step, "undo").is_some() {
            return Ok(());
        }
        if note.torn {
            self.ctx.warn(format!(
                "{}: it was interrupted while it changed rows, so not all of them may be what they were. The backup {} has them",
                note.step,
                note.before.as_deref().unwrap_or("from before it")
            ));
        }
        for (there, here) in self.logs(note)? {
            self.restore_log(note, m, way, &there, &here)?;
        }
        Ok(())
    }

    /// Values of the form that stays count more than rules that only the other one has.
    /// What this changes is written down too, for the next way there.
    fn give_back(
        &mut self,
        merge: &Merge,
        stays: &Table,
        mut made: Option<(&mut Note, String)>,
    ) -> Result<u64> {
        loop {
            let done = match &mut made {
                Some((note, before)) => {
                    let kind = |what: &str| format!("{what}:{before}:{}", note.logs);
                    let kinds = (kind("made"), Some(kind("unmade")));
                    let key = merge.columns.iter().filter(|c| c.key);
                    let all = Logged {
                        table: merge.table.clone(),
                        key: key.map(|c| c.live.clone()).collect(),
                        columns: merge.columns.iter().map(|c| c.live.clone()).collect(),
                    };
                    self.logged(note, vec![all], kinds, |db, log| db.merge(merge, log))?
                }
                None => self.db.merge(merge, None)?,
            };
            let rule = match done {
                Merged::Rows(n) => return Ok(n),
                Merged::Forbidden(rule) => rule,
            };
            let table = &merge.table;
            let live = self.live()?;
            let there = live.table(table).filter(|t| t.has_rule(&rule));
            let Some(there) = there.filter(|_| !stays.has_rule(&rule)) else {
                let e = err!(
                    Conflict,
                    "{table}: rows that have to come back do not fit {rule}, as others have been written since"
                );
                return Err(e.with_hint("change these, and run the same command again"));
            };
            self.ctx.warn(format!(
                "{table}: {rule} goes now, as rows that come back do not fit it"
            ));
            let change = match there.indexes.iter().any(|i| i.name == rule) {
                true => Change::DropIndex(Name::new(&table.schema, &rule)),
                false => Change::DropRule {
                    table: table.clone(),
                    name: rule,
                },
            };
            self.task(Task::Short(vec![change]))?;
        }
    }

    fn restore_log(
        &mut self,
        note: &mut Note,
        m: &Move,
        way: Way,
        there: &Kept,
        here: &Kept,
    ) -> Result<()> {
        let before = self.before(note)?.unwrap_or_default();
        let old = note.old.clone();
        // How the old form is called as long as both are there.
        let called = |name: &Name| {
            let moved = m.tables.iter().find(|x| match way {
                Way::Undone => x.from == *name,
                Way::On => x.to == *name,
            });
            moved.map(|x| {
                let pairs = x.links.iter().filter_map(|l| match way {
                    Way::Undone => l.from.clone().map(|c| (c.clone(), c)),
                    Way::On => l.to.clone().map(|c| (c, l.beside.clone())),
                });
                (x.to.clone(), pairs.collect::<BTreeMap<_, _>>())
            })
        };
        for (t, keys) in parents_first(&old) {
            let (table, names) = called(&t.name).unzip();
            let table = table.unwrap_or_else(|| t.name.clone());
            let Some(mut merge) = merge(t, &table, names, there, Some(here), Form::Old) else {
                continue;
            };
            merge.targets = targets_of(t, keys, &called);
            let n = self.give_back(&merge, t, Some((&mut *note, before.clone())))?;
            self.ctx
                .info(format!("{}: {n} rows are what they were", t.name));
        }
        Ok(())
    }

    /// What the way back has undone comes again as it was then. So rows that the step had
    /// made are the same ones, and what refers to them still does. `rows`: nothing but these.
    fn redo(&mut self, note: &mut Note, m: &Move, rows: bool) -> Result<()> {
        if note.back || self.settings.to.is_empty() {
            return Ok(());
        }
        let wanted = label(&note.the_step()?, "made:");
        let all = self.shelf()?.of_step(&self.source.to_string(), &wanted);
        let last = all.first().and_then(|(_, rest)| rest.rsplit_once(':'));
        let Some((last, _)) = last else {
            return Ok(());
        };
        let called = |name: &Name| {
            let x = m.tables.iter().find(|x| x.from == *name)?;
            let own = x.links.iter().filter_map(|l| l.from.clone());
            Some((x.to.clone(), own.map(|c| (c.clone(), c)).collect()))
        };
        for (there, here) in self.pairs(note, "made", "unmade", last)? {
            for (t, keys) in parents_first(&m.from) {
                let (table, names) = called(&t.name).unzip();
                let table = table.unwrap_or_else(|| t.name.clone());
                let made = merge(t, &table, names, &there, Some(&here), Form::Old);
                let Some(mut merge) = made else {
                    continue;
                };
                merge.only_rows = rows;
                merge.targets = targets_of(t, keys, &called);
                let moved = m.tables.iter().find(|x| x.from == t.name);
                if let Some(x) = moved
                    && let Some(b) = m.to.table(&x.to)
                    && let Some((_, there)) = there.called(Form::New, &x.to)
                {
                    for l in x.links.iter().filter(|l| l.comes()) {
                        let c = l.to.as_ref().and_then(|c| b.column(c));
                        let c = c.filter(|c| c.computed.is_none());
                        if let Some((c, there)) = c.and_then(|c| Some((c, there.get(&c.name)?))) {
                            merge.columns.push(Cell {
                                live: l.beside.clone(),
                                there: there.clone(),
                                here: there.clone(),
                                ty: m.type_beside(&c.ty),
                                key: false,
                                extra: true,
                            });
                        }
                    }
                }
                let tables = logged_table(t, m).into_iter().collect();
                let kinds = Self::kinds(note);
                match self.logged(note, tables, kinds, |db, log| db.merge(&merge, log))? {
                    Merged::Rows(0) => {}
                    Merged::Rows(n) => self.ctx.info(format!(
                        "{table}: {n} rows are again what the step had made of them"
                    )),
                    Merged::Forbidden(rule) => self.ctx.warn(format!(
                        "{table}: not all rows are again what the step had made of them, as they do not fit {rule}"
                    )),
                }
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------------ back

    /// `last` is how many steps the database has gone, if somebody knows that already.
    fn back(&mut self, last: Option<usize>) -> Result<()> {
        if let Some(mut note) = self.db.note()? {
            self.told(&note);
            if self.settings.dry_run {
                return self.would(&Note { back: true, ..note });
            }
            return match (note.back, note.left) {
                (_, Some(_)) => {
                    self.leave(&mut note, Way::On)?;
                    self.ctx
                        .info("that was the end of it. Run the same command again to undo it");
                    Ok(())
                }
                (false, None) => self.leave(&mut note, Way::Undone),
                (true, None) => {
                    if note.stage < Stage::Both {
                        self.go(&mut note)?;
                    }
                    self.may_leave(&mut note).map(drop)
                }
            };
        }
        let live = self.live()?;
        let path = self.path()?;
        let last = match last {
            Some(last) => last,
            None => path.place(self.db, &live, self.ctx)?.at,
        };
        let Some(at) = last.checked_sub(1) else {
            bail!(Conflict, "the database is as it was before all steps");
        };
        let old = path.schema_at(at, &live, self.ctx)?;
        let new = path.schema_at(at + 1, &live, self.ctx)?;
        let step = path.steps[at].step.clone();
        let mut note = Note {
            step: step.name.clone(),
            text: step.print(&Scope::default()),
            old: as_printed(old, &live),
            new: as_printed(new, &live),
            back: true,
            stage: Stage::Begun,
            left: None,
            before: None,
            logs: 0,
            torn: false,
        };
        self.told(&note);
        if self.settings.dry_run {
            return self.would(&note);
        }
        self.keeps_type(&note, &note.as_move(self.db)?);
        let forward = Move::new(&note.old, &note.new, &step, false, self.db)?;
        if changes_rows(&forward) {
            self.backup(&note, "back", &[])?;
        }
        self.db.set_note(Some(&note))?;
        self.go(&mut note)?;
        self.may_leave(&mut note)?;
        let only_rows = step.from == step.to;
        if let Some(done) = section(&step, "done").filter(|_| only_rows)
            && self.db.holds(done)?
        {
            self.ctx.warn(format!(
                "{}: the query below done: still says yes, so the step counts as done. It needs an undo after which that says no",
                step.name
            ));
        }
        Ok(())
    }
}

/// What a backup is for. The fingerprints are those of the step, as the database may
/// print its own schema in another way.
fn label(step: &Step, kind: &str) -> String {
    format!("{} {} {} {kind}", step.name, step.from, step.to)
}

impl Left {
    fn other(self) -> Self {
        match self {
            Self::Old => Self::New,
            Self::New => Self::Old,
        }
    }

    /// The kind of backup that is made while both forms are there, right before this one
    /// is the only one.
    fn leave(self) -> &'static str {
        match self {
            Self::Old => "leave-new",
            Self::New => "leave-old",
        }
    }

    /// The one after it, if rows were taken out.
    fn aside(self) -> &'static str {
        match self {
            Self::Old => "aside-new",
            Self::New => "aside-old",
        }
    }
}

fn rows_of(n: u64, what: &Demand) -> String {
    format!("{n} {} of {what}", if n == 1 { "row" } else { "rows" })
}

/// Somebody else may have changed the database while both forms are there.
fn unchanged(note: &Note, m: &Move, live: &Schema) -> Result<()> {
    let odd = strange(m, live);
    if odd.is_empty() {
        return Ok(());
    }
    let e = err!(
        Conflict,
        "{}: the database has changed meanwhile, and not by this step: {}",
        note.step,
        told(&odd)
    );
    Err(e.with_hint("change it back, and run the same command again"))
}

/// The same schema, with the words of the database where both say the same.
fn as_printed(wanted: Schema, live: &Schema) -> Schema {
    match alike::changes(&wanted, live).is_empty() {
        true => live.clone(),
        false => wanted,
    }
}

/// SQL of a person, or an answer for some rows, changes what both forms share.
fn changes_rows(m: &Move) -> bool {
    let mut links = m.tables.iter().flat_map(|t| &t.links);
    m.run.is_some() || m.after.is_some() || links.any(|l| l.misfit.is_some())
}

/// How a log has to know a table of the form that a move begins with.
fn logged_table(t: &Table, m: &Move) -> Option<Logged> {
    let key = t.primary_key.as_ref()?;
    let moved = m.tables.iter().find(|x| x.from == t.name);
    let columns = t.columns.iter().filter(|c| c.computed.is_none());
    Some(Logged {
        table: moved.map_or(&t.name, |x| &x.to).clone(),
        key: key.columns.clone(),
        columns: columns.map(|c| c.name.clone()).collect(),
    })
}

/// Nothing goes unless somebody has said so.
fn dropped(step: &Step, m: &Move) -> Result<()> {
    use crate::schema::steps::What;
    let says = |table: &Name, column: Option<&str>| {
        let lines = step.tables.iter().filter(|t| t.name == *table);
        let mut lines = lines.flat_map(|t| &t.lines);
        lines.any(|l| l.column.as_deref() == column && l.what == What::Drop)
    };
    let mut open: Vec<String> = Vec::new();
    for name in m.gone.iter().filter(|n| !says(n, None)) {
        open.push(name.to_string());
    }
    for t in &m.tables {
        for l in t.links.iter().filter(|l| l.to.is_none()) {
            let column = l.from.as_deref().unwrap_or_default();
            if !says(&t.to, Some(column)) && m.from.table(&t.from).is_some() {
                let computed = m.from.table(&t.from).and_then(|f| f.column(column));
                if computed.is_some_and(|c| c.computed.is_none()) {
                    open.push(format!("{}.{column}", t.to));
                }
            }
        }
    }
    if open.is_empty() {
        return Ok(());
    }
    let e = err!(
        Conflict,
        "{}: these would go, but the step does not say drop: {}",
        step.name,
        open.join(", ")
    );
    Err(e.with_hint("drain schema derive-steps asks about them"))
}

fn what(changes: &[Change]) -> String {
    let table = changes.iter().find_map(|c| match c {
        Change::AddColumn { table, .. }
        | Change::AddRule { table, .. }
        | Change::Require { table, .. }
        | Change::Promote { table, .. }
        | Change::RenameTable { to: table, .. } => Some(table.to_string()),
        Change::Follow(f) => Some(f.table.to_string()),
        Change::Unfollow(table) => Some(table.to_string()),
        _ => None,
    });
    table.unwrap_or_else(|| "a short change".into())
}

fn demand(table: &Name, rule: &Rule) -> Option<Demand> {
    let table = table.clone();
    Some(match rule {
        Rule::Filled { column, .. } => Demand::Filled {
            table,
            column: column.clone(),
        },
        Rule::Check(c) => Demand::Check {
            table,
            name: c.name.strip_prefix(OWN).unwrap_or(&c.name).into(),
            expression: c.expression.clone(),
        },
        Rule::ForeignKey(key) => Demand::Target {
            table,
            key: key.clone(),
        },
        Rule::Other(_) => return None,
    })
}

/// What the rows have to be for one form to be the only one.
fn demands(m: &Move, before: &[Task], live: &Schema, undone: bool) -> Vec<Demand> {
    let mut all = Vec::new();
    let proven: BTreeSet<&str> = before
        .iter()
        .filter_map(|t| match t {
            Task::Prove { rule, .. } => Some(rule.as_str()),
            _ => None,
        })
        .collect();
    for task in before {
        match task {
            Task::Short(changes) => {
                for c in changes {
                    if let Change::AddRule { table, rule } = c
                        && proven.contains(rule.name())
                    {
                        all.extend(demand(table, rule));
                    }
                }
            }
            Task::Build { table, index, .. } if index.unique => {
                let t = live.table(table);
                let key = t.and_then(|t| t.primary_key.as_ref());
                all.push(Demand::Unique {
                    table: table.clone(),
                    index: index.clone(),
                    key: key.map(|k| k.columns.clone()).unwrap_or_default(),
                });
            }
            // It is there, but nobody has looked at the older rows.
            Task::Prove { table, rule } => {
                let Some(t) = live.table(table) else {
                    continue;
                };
                if let Some(c) = t.checks.iter().find(|c| c.name == *rule) {
                    all.extend(demand(table, &Rule::Check(c.clone())));
                }
                if let Some(k) = t.foreign_keys.iter().find(|k| k.name == *rule) {
                    all.extend(demand(table, &Rule::ForeignKey(k.clone())));
                }
            }
            _ => {}
        }
    }
    for t in &m.tables {
        for l in t.links.iter().filter(|l| l.is_pair()) {
            let (Some(from), how) = (&l.from, if undone { &l.down } else { &l.up }) else {
                continue;
            };
            if *how == Some(How::Same) {
                let (from, to) = (from.clone(), l.beside.clone());
                let (from, to) = if undone { (to, from) } else { (from, to) };
                let table = t.to.clone();
                if live
                    .table(&table)
                    .is_some_and(|x| x.column(&l.beside).is_some())
                {
                    all.push(Demand::Kept { table, from, to });
                }
            }
        }
    }
    all
}

/// Rows that refer to others that are taken out have no place either.
fn targets(m: &Move, live: &Schema, undone: bool) -> Vec<Demand> {
    let goal = if undone { &m.from } else { &m.to };
    let mut all = Vec::new();
    for t in &live.tables {
        for k in t
            .foreign_keys
            .iter()
            .filter(|k| !is_own(&k.name) && !k.not_valid)
        {
            let stays = goal
                .tables
                .iter()
                .any(|g| g.foreign_keys.iter().any(|x| x.name == k.name));
            if stays {
                all.push(Demand::Target {
                    table: t.name.clone(),
                    key: k.clone(),
                });
            }
        }
    }
    all
}

/// The cells of a table of one form in two archives. `names` are those that its columns
/// have now.
fn merge<'a>(
    t: &Table,
    live: &Name,
    names: Option<BTreeMap<String, String>>,
    there: &'a Kept,
    here: Option<&'a Kept>,
    form: Form,
) -> Option<Merge<'a>> {
    let key = t.primary_key.as_ref()?;
    let (name, in_there) = there.called(form, &t.name)?;
    let (other, in_here) = match here {
        Some(here) => here.called(form, &t.name)?,
        None => (name.clone(), in_there.clone()),
    };
    if !there.has_rows(&name) && !here.is_some_and(|h| h.has_rows(&other)) {
        return None;
    }
    let mut columns = Vec::new();
    for c in t.columns.iter().filter(|c| c.computed.is_none()) {
        let live = match &names {
            Some(names) => names.get(&c.name)?.clone(),
            None => c.name.clone(),
        };
        columns.push(Cell {
            live,
            there: in_there.get(&c.name)?.clone(),
            here: in_here.get(&c.name)?.clone(),
            ty: c.ty.clone(),
            key: key.columns.contains(&c.name),
            extra: false,
        });
    }
    Some(Merge {
        table: live.clone(),
        there: there.memory((form, &t.name), (form, &t.name), &[])?,
        here: match here {
            Some(here) => Some(here.memory((form, &t.name), (form, &t.name), &[])?),
            None => None,
        },
        columns,
        only_rows: false,
        targets: Vec::new(),
    })
}

/// Tables in an order in which rows can come back, and those of their foreign keys whose
/// tables are before them. Some may refer to each other, and then one of them is first.
fn parents_first(s: &Schema) -> Vec<(&Table, Vec<&ForeignKey>)> {
    let mut rest: Vec<&Table> = s.tables.iter().collect();
    let mut done: HashSet<&Name> = HashSet::new();
    let mut out = Vec::new();
    while !rest.is_empty() {
        let waits = |t: &&Table| {
            let mut keys = t.foreign_keys.iter();
            keys.any(|k| k.table != t.name && !done.contains(&k.table))
        };
        let at = rest.iter().position(|t| !waits(t)).unwrap_or(0);
        let t = rest.remove(at);
        let keys = t.foreign_keys.iter();
        out.push((t, keys.filter(|k| done.contains(&k.table)).collect()));
        done.insert(&t.name);
    }
    out
}

/// Foreign keys by the names of now.
fn targets_of(
    t: &Table,
    keys: Vec<&ForeignKey>,
    called: &dyn Fn(&Name) -> Option<Called>,
) -> Vec<ForeignKey> {
    let own = called(&t.name).map(|(_, names)| names);
    let named = |names: &Option<BTreeMap<String, String>>, columns: &[String]| {
        let name = |c: &String| names.as_ref().and_then(|n| n.get(c)).unwrap_or(c).clone();
        columns.iter().map(name).collect()
    };
    let keys = keys.into_iter().map(|k| {
        let (table, names) = called(&k.table).unzip();
        ForeignKey {
            columns: named(&own, &k.columns),
            table: table.unwrap_or_else(|| k.table.clone()),
            target: named(&names, &k.target),
            ..k.clone()
        }
    });
    keys.collect()
}

// ------------------------------------------------------------------------ rehearse

type Digests = BTreeMap<Name, (u64, String)>;

/// A test database, and nothing but it.
pub fn rehearse(settings: &Settings, ctx: &Ctx) -> Result<Rehearsed> {
    let started = Instant::now();
    if settings.from.is_none() {
        bail!(Usage, "say where the archive is: from");
    }
    let [to] = &settings.to[..] else {
        bail!(Usage, "say which test database to use: to");
    };
    if Source::parse(to.expose())?.is_none() {
        let e = err!(
            Usage,
            "a rehearsal needs a database, to restore the archive into"
        );
        return Err(e.with_hint("drain rehearse s3://backups/shop postgres://localhost/test"));
    }
    ctx.info("restoring the archive");
    let restored = Settings {
        // They are only not compared.
        exclude_tables: Vec::new(),
        finish: false,
        ..settings.clone()
    };
    jobs::restore(&restored, ctx)?;
    let temp = TempDir::new(settings.temp_dir.as_deref())?;
    let inner = Settings {
        from: Some(to.clone()),
        to: vec![Secret::new(temp.path().to_string_lossy())],
        name: Some("rehearsal".into()),
        finish: true,
        replace: false,
        dry_run: false,
        schema_only: false,
        data_only: false,
        databases: Vec::new(),
        tables: Vec::new(),
        exclude_tables: Vec::new(),
        columns: Vec::new(),
        format: None,
        keep: Default::default(),
        encrypt_to: Vec::new(),
        password: None,
        identity: Vec::new(),
        ..settings.clone()
    };
    let mut out = Rehearsed {
        archive: archive(settings, ctx)?,
        ..Rehearsed::default()
    };
    let gone = |job: &Job, live: &Schema| Ok(job.path()?.place(job.db, live, job.ctx)?.at);
    let (schema, before, first) = with(&inner, ctx, |job| {
        let live = job.live()?;
        let digests = digests(job, &live)?;
        let gone = match job.db.note()? {
            Some(_) => bail!(
                Conflict,
                "the archive is from the middle of a migration: drain finish or drain rollback ends it"
            ),
            None => gone(job, &live)?,
        };
        Ok((live, digests, gone))
    })?;
    ctx.info("the way there");
    out.forward = migrate(&inner, ctx)?;
    // They go with the directory that they are in.
    out.forward.archives.clear();
    ctx.info("the way back");
    let last = with(&inner, ctx, |job| gone(job, &job.live()?))?;
    for at in (first..last).rev() {
        let one = with(&inner, ctx, |job| {
            job.back(Some(at + 1))?;
            job.done()
        })?;
        out.back.database = one.database;
        out.back.steps.extend(one.steps);
        out.back.longest = out.back.longest.max(one.longest);
        out.back.elapsed += one.elapsed;
    }
    let (now, after) = with(&inner, ctx, |job| {
        let live = job.live()?;
        let digests = digests(job, &schema)?;
        Ok((live, digests))
    })?;
    let odd = alike::changes(&schema, &now);
    out.different
        .extend(odd.iter().map(|c| told(std::slice::from_ref(c))));
    for (name, (rows, sum)) in &before {
        if settings.exclude_tables.iter().any(|p| means(p, name)) {
            continue;
        }
        out.tables += 1;
        out.rows += rows;
        match after.get(name) {
            Some((n, _)) if n != rows => out
                .different
                .push(format!("{name}: {rows} rows before, and {n} after")),
            Some((_, s)) if s != sum => {
                out.different
                    .push(format!("{name}: not all values are what they were"));
            }
            Some(_) => {}
            None => out.different.push(format!("{name}: it has not come back")),
        }
    }
    // What works once may not work again.
    ctx.info("the way there once more");
    let again = migrate(&inner, ctx)?;
    out.forward.longest = out.forward.longest.max(again.longest);
    out.elapsed = started.elapsed();
    Ok(out)
}

/// What the archive is called that is restored.
fn archive(settings: &Settings, ctx: &Ctx) -> Result<String> {
    let listed = Settings {
        to: settings.from.iter().cloned().collect(),
        ..settings.clone()
    };
    // It may also be a single file.
    let runs = jobs::list(&listed, ctx).unwrap_or_default();
    Ok(match runs.first() {
        Some(run) => run.label(),
        None => "the archive".into(),
    })
}

fn digests(job: &Job, schema: &Schema) -> Result<Digests> {
    let live = job.live()?;
    let mut all = Digests::new();
    for t in &schema.tables {
        // Each part counts for itself.
        let Some(l) = live.table(&t.name).filter(|_| t.partition_by.is_none()) else {
            continue;
        };
        let columns = t.columns.iter().filter(|c| l.column(&c.name).is_some());
        let mut columns: Vec<String> = columns.map(|c| c.name.clone()).collect();
        columns.sort();
        all.insert(t.name.clone(), job.db.digest(&t.name, &columns)?);
    }
    Ok(all)
}
