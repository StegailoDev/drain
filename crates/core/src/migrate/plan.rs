//! What has to be done to a database for the form to come, in which order, and what of
//! it others have to wait for.
//!
//! There are two parts. [`begin`] puts the new form next to the old one, and takes away
//! nothing. [`end`] leaves only one of them. Both look at what is there and add what is
//! missing, so a migration that was interrupted goes on where it was.
//!
//! Nothing here is the language of a database: that is what an engine makes of it.

use super::alike;
use super::moves::{Abilities, grows};
use super::moves::{How, Link, Misfit, Move, Moved, OWN, aside, mentions, renamed};
use crate::error::{Result, bail, err};
use crate::schema::fingerprint as form;
use crate::schema::sql::{mentioned, value_sql};
use crate::schema::text;
use crate::schema::*;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Something that a row has to keep to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rule {
    Check(Check),
    /// A check that a column has a value.
    Filled {
        name: String,
        column: String,
    },
    ForeignKey(ForeignKey),
    Other(Constraint),
}

impl Rule {
    pub fn name(&self) -> &str {
        match self {
            Self::Check(c) => &c.name,
            Self::Filled { name, .. } => name,
            Self::ForeignKey(k) => &k.name,
            Self::Other(c) => &c.name,
        }
    }
}

/// One change of a form.
#[allow(clippy::enum_variant_names, reason = "they are commands")]
#[derive(Clone, Debug)]
pub enum Change {
    /// All that this schema has is new. Functions may be there already.
    Make(Box<Schema>),
    RenameTable {
        from: Name,
        to: Name,
    },
    /// Programs still find a table under its old name.
    Window {
        name: Name,
        of: Name,
        columns: Vec<String>,
    },
    CloseWindow(Name),
    /// `first` is what all rows have at once. Without it, they have nothing yet.
    AddColumn {
        table: Name,
        column: Box<Column>,
        first: Option<String>,
    },
    DropColumn {
        table: Name,
        column: String,
    },
    RenameColumn {
        table: Name,
        from: String,
        to: String,
    },
    ChangeType {
        table: Name,
        column: String,
        ty: Type,
    },
    /// A column may be without a value, or not any more.
    Allow {
        table: Name,
        column: String,
    },
    Require {
        table: Name,
        column: String,
    },
    Default {
        table: Name,
        column: String,
        value: Option<Value>,
    },
    /// Who counts for a column. It goes on from where the one before is.
    Count {
        table: Name,
        column: String,
        from: Option<Auto>,
        to: Option<Auto>,
    },
    /// Only for what is written from now on.
    AddRule {
        table: Name,
        rule: Rule,
    },
    DropRule {
        table: Name,
        name: String,
    },
    RenameRule {
        table: Name,
        from: String,
        to: String,
    },
    /// An index becomes the one of a key.
    Promote {
        table: Name,
        index: String,
        key: Key,
        primary: bool,
    },
    DropIndex(Name),
    RenameIndex {
        from: Name,
        to: String,
    },
    Options {
        table: Name,
        from: Vec<String>,
        to: Vec<String>,
    },
    Logged {
        table: Name,
        logged: bool,
    },
    Follow(Box<Follow>),
    Unfollow(Name),
    DropTrigger {
        on: Name,
        name: String,
    },
    DropView(Box<View>),
    DropTables(Vec<Name>),
    DropFunction(Function),
    DropSequence(Name),
    ChangeSequence(Box<Sequence>),
    DropWords(Name),
    RenameWords {
        from: Name,
        to: Name,
    },
    ChangeDomain {
        from: Box<Domain>,
        to: Box<Domain>,
        tighter: bool,
    },
    DropDomain(Name),
    DropOther(Other),
    DropExtension(String),
    DropSchema(String),
    Comments {
        from: Box<Schema>,
        to: Box<Schema>,
    },
}

impl Change {
    /// The form that is left does not miss anything, and nothing is stricter.
    fn is_silent(&self) -> bool {
        matches!(
            self,
            Self::Comments { .. }
                | Self::RenameRule { .. }
                | Self::RenameIndex { .. }
                | Self::Options { .. }
        )
    }
}

/// A piece of work that is done or not. Between two of them, a migration can stop.
#[derive(Clone, Debug)]
pub enum Task {
    /// All of it or nothing. Others wait for it, so it has to be short.
    Short(Vec<Change>),
    /// One more word for a list.
    Word {
        of: Name,
        word: String,
        before: Option<String>,
    },
    /// Nobody waits for these, and they take as long as they need.
    Build {
        table: Name,
        index: Index,
        early: bool,
    },
    Prove {
        table: Name,
        rule: String,
    },
    Fill(Box<Fill>),
    /// Rows of a table that was there before, from an archive.
    Bring(Name),
    Run {
        sql: String,
        after: bool,
    },
    /// A view that holds rows.
    Hold(Box<View>),
    /// A stage is reached.
    Reached(Stage),
}

/// How far a move is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    #[default]
    Begun,
    /// All rows have both forms.
    Filled,
    /// SQL of a person has run.
    Ran,
    /// Programs can work with both forms.
    Both,
}

impl Stage {
    pub const ALL: [(Self, &str); 4] = [
        (Self::Begun, "begun"),
        (Self::Filled, "filled"),
        (Self::Ran, "ran"),
        (Self::Both, "both"),
    ];

    pub fn as_str(self) -> &'static str {
        Self::ALL[self as usize].1
    }
}

/// Keeps both forms in step while programs write to either of them.
#[derive(Clone, Debug)]
pub struct Follow {
    pub table: Name,
    /// The names in both forms, how they are called now, and what a computed one is.
    pub from: Vec<(String, String, Option<String>)>,
    pub to: Vec<(String, String, Option<String>)>,
    pub links: Vec<Linked>,
    /// Not all rows have a value yet.
    pub filling: bool,
}

#[derive(Clone, Debug)]
pub struct Linked {
    pub link: Link,
    /// What the column has for now.
    pub from: Option<Type>,
    pub to: Option<Type>,
    /// In the form that a program does not know, if it says nothing about it.
    pub default: Option<String>,
    pub old_rows: Option<String>,
}

/// Values for rows that are there already.
#[derive(Clone, Debug)]
pub struct Fill {
    pub table: Name,
    pub columns: Vec<Filled>,
}

#[derive(Clone, Debug)]
pub struct Filled {
    pub column: String,
    /// The name in the form to come, as an archive of that form has it.
    pub name: String,
    pub ty: Type,
    pub value: Given,
    /// Only rows with such a value get another one. Otherwise those without one.
    pub misfit: Option<Misfit>,
    /// Columns that the value comes from. If they are what they were, the value is too.
    pub depends: Vec<String>,
    /// The column of a table that it refers to. What an archive says is only taken if
    /// that row is still there.
    pub target: Option<(Name, String)>,
}

impl Filled {
    /// Rows without a value would only stay without one.
    pub fn is_nothing(&self) -> bool {
        matches!(self.value, Given::Nothing) && self.misfit.is_none()
    }
}

#[derive(Clone, Debug)]
pub enum Given {
    /// From this column, of this type.
    Same(String, Type),
    Sql(String),
    /// The next number of this one.
    Number(Name),
    /// Only an archive may know.
    Nothing,
}

/// The same without comments: they are no reason to make something again.
pub fn silent(s: &Schema) -> Schema {
    let mut s = s.clone();
    s.schemas.iter_mut().for_each(|x| x.comment = None);
    s.enums.iter_mut().for_each(|x| x.comment = None);
    s.sequences.iter_mut().for_each(|x| x.comment = None);
    s.functions.iter_mut().for_each(|x| x.comment = None);
    s.triggers.iter_mut().for_each(|x| x.comment = None);
    for d in &mut s.domains {
        d.comment = None;
        d.checks.iter_mut().for_each(|x| x.comment = None);
    }
    for v in &mut s.views {
        v.comment = None;
        v.indexes.iter_mut().for_each(|x| x.comment = None);
    }
    for t in &mut s.tables {
        t.comment = None;
        t.columns.iter_mut().for_each(|x| x.comment = None);
        t.primary_key.iter_mut().for_each(|x| x.comment = None);
        t.uniques.iter_mut().for_each(|x| x.comment = None);
        t.checks.iter_mut().for_each(|x| x.comment = None);
        t.foreign_keys.iter_mut().for_each(|x| x.comment = None);
        t.indexes.iter_mut().for_each(|x| x.comment = None);
        t.constraints.iter_mut().for_each(|x| x.comment = None);
    }
    s
}

/// The index that a key has.
fn index_of(k: &Key) -> Index {
    Index {
        name: k.name.clone(),
        unique: true,
        nulls_equal: k.nulls_equal,
        method: "btree".into(),
        parts: k
            .columns
            .iter()
            .map(|c| IndexPart {
                of: IndexOf::Column(c.clone()),
                collation: None,
                class: None,
                descending: false,
                nulls_first: None,
            })
            .collect(),
        include: k.include.clone(),
        options: Vec::new(),
        predicate: None,
        comment: None,
    }
}

/// An index, and whether it is that of a key.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Use {
    Primary(Key),
    Unique(Key),
    Alone,
}

fn indexes(t: &Table) -> Vec<(Index, Use)> {
    let first = t.primary_key.iter();
    let first = first.map(|k| (index_of(k), Use::Primary(k.clone())));
    let keys = t.uniques.iter();
    let keys = keys.map(|k| (index_of(k), Use::Unique(k.clone())));
    let alone = t.indexes.iter().map(|i| (i.clone(), Use::Alone));
    first.chain(keys).chain(alone).collect()
}

type Names<'a> = HashMap<&'a str, &'a str>;

fn word<'a>(names: &Names<'a>, name: &'a str) -> String {
    names.get(name).copied().unwrap_or(name).to_string()
}

fn words(names: &Names, list: &[String]) -> Vec<String> {
    list.iter().map(|c| word(names, c)).collect()
}

/// An index with other names for its columns.
fn index_as(i: &Index, names: &Names) -> Index {
    let mut i = i.clone();
    for part in &mut i.parts {
        part.of = match &part.of {
            IndexOf::Column(c) => IndexOf::Column(word(names, c)),
            IndexOf::Expression(sql) => IndexOf::Expression(renamed(sql, names)),
        };
    }
    i.include = words(names, &i.include);
    i.predicate = i.predicate.map(|sql| renamed(&sql, names));
    i
}

fn check_as(c: &Check, names: &Names) -> Check {
    Check {
        expression: renamed(&c.expression, names),
        ..c.clone()
    }
}

/// What an index is, whatever it is called.
fn shape(i: &Index) -> String {
    form::index(&alike::index(i)).to_string()
}

fn rule_shape(c: &Check) -> String {
    let c = Check {
        not_valid: false,
        ..c.clone()
    };
    form::check(&alike::check(&c)).to_string()
}

fn key_shape(k: &ForeignKey) -> String {
    let k = ForeignKey {
        not_valid: false,
        ..k.clone()
    };
    form::foreign_key(&k).to_string()
}

fn view_shape(v: &View) -> String {
    form::view(&alike::view(v)).to_string()
}

fn same_value(a: &Option<Value>, b: &Option<Value>) -> bool {
    a.as_ref().map(alike::value) == b.as_ref().map(alike::value)
}

/// Whether something was made by drain for the time of a migration.
pub fn is_own(name: &str) -> bool {
    name.trim_start_matches(['!', '~']).starts_with(OWN)
}

/// Functions may differ in their arguments alone.
fn same_function(a: &Function, b: &Function) -> bool {
    a.name == b.name && a.arguments == b.arguments
}

/// What a function returns: it cannot be replaced by one that returns something else.
fn returns(f: &Function) -> String {
    let list = text::solid(&f.definition);
    let Some(from) = list.iter().position(|t| t.is("returns")) else {
        return String::new();
    };
    let ends = |t: &text::Token| {
        ["language", "as", "window", "immutable", "stable", "strict"]
            .iter()
            .any(|w| t.is(w))
    };
    let words = list[from..].iter().take_while(|t| !ends(t));
    words.map(|t| t.text).collect::<Vec<_>>().join(" ")
}

/// A trigger without the name of its table, which may be another one.
fn trigger_shape(t: &Trigger) -> String {
    let list = text::solid(&text::expression(&t.definition))
        .iter()
        .map(|t| t.text.to_string())
        .collect::<Vec<_>>();
    let on = list.iter().position(|t| t == "ON").unwrap_or(0);
    let to = match list.get(on + 2).map(String::as_str) {
        Some(".") => on + 4,
        _ => on + 2,
    };
    let rest = list.get(to..).unwrap_or_default().join(" ");
    let fires = form::trigger(&Trigger {
        definition: String::new(),
        comment: None,
        ..t.clone()
    });
    // The newer word for the same.
    let rest = rest.replace("EXECUTE PROCEDURE", "EXECUTE FUNCTION");
    format!("{} {rest} {fires}", list[..on].join(" "))
}

/// Views in an order in which each comes after those that it reads.
fn views_in_order(s: &Schema) -> Vec<&View> {
    let mut left: Vec<(&View, Vec<Name>)> = s
        .views
        .iter()
        .map(|v| (v, mentioned(&v.definition)))
        .collect();
    let mut out: Vec<&View> = Vec::new();
    while !left.is_empty() {
        let open: Vec<Name> = left.iter().map(|(v, _)| v.name.clone()).collect();
        let ready = |(v, needs): &(&View, Vec<Name>)| {
            !needs.iter().any(|n| *n != v.name && open.contains(n))
        };
        let (now, later): (Vec<_>, Vec<_>) = left.into_iter().partition(ready);
        if now.is_empty() {
            out.extend(later.into_iter().map(|(v, _)| v));
            break;
        }
        out.extend(now.into_iter().map(|(v, _)| v));
        left = later;
    }
    out
}

/// Views that read one of these, also through others, and after each other.
fn readers<'a>(s: &'a Schema, of: &HashSet<Name>) -> Vec<&'a View> {
    let mut reached = of.clone();
    let mut out = Vec::new();
    for v in views_in_order(s) {
        if mentioned(&v.definition).iter().any(|n| reached.contains(n)) {
            reached.insert(v.name.clone());
            out.push(v);
        }
    }
    out
}

fn is_empty(s: &Schema) -> bool {
    *s == Schema::default()
}

fn make(s: Schema, out: &mut Vec<Change>) {
    if !is_empty(&s) {
        out.push(Change::Make(Box::new(s)));
    }
}

fn short(changes: Vec<Change>, tasks: &mut Vec<Task>) {
    if !changes.is_empty() {
        tasks.push(Task::Short(changes));
    }
}

/// Names of things that share one space with tables and indexes.
fn relations(s: &Schema) -> HashSet<Name> {
    let mut all: HashSet<Name> = s.tables.iter().map(|t| t.name.clone()).collect();
    all.extend(s.views.iter().map(|v| v.name.clone()));
    all.extend(s.sequences.iter().map(|x| x.name.clone()));
    for t in &s.tables {
        let own = indexes(t).into_iter();
        all.extend(own.map(|(i, _)| Name::new(&t.name.schema, i.name)));
    }
    for v in &s.views {
        let own = v.indexes.iter();
        all.extend(own.map(|i| Name::new(&v.name.schema, &i.name)));
    }
    all
}

/// Kinds of other things that tables may need.
fn is_early(o: &Other) -> bool {
    crate::schema::sql::EARLY.contains(&o.kind.as_str())
}

// --------------------------------------------------------------------------- begin

struct Begin<'a> {
    m: &'a Move,
    x: Schema,
    y: Schema,
    live: Schema,
    can: &'a dyn Abilities,
    /// Names that only mean in the end what the new form says.
    later: HashSet<String>,
    tasks: Vec<Task>,
}

/// Puts the form to come next to the one that is there.
pub fn begin(
    m: &Move,
    live: &Schema,
    reached: Option<Stage>,
    can: &dyn Abilities,
) -> Result<Vec<Task>> {
    let links = m.tables.iter().flat_map(|t| &t.links);
    let renamed = links.filter(|l| l.to.as_ref().is_some_and(|to| *to != l.beside));
    let mut later: HashSet<String> = renamed.filter_map(|l| l.to.clone()).collect();
    later.extend(m.words.iter().map(|w| w.name.clone()));
    let mut b = Begin {
        m,
        x: silent(&m.from),
        y: silent(&m.to),
        live: silent(live),
        can,
        later,
        tasks: Vec::new(),
    };
    let reached = reached.unwrap_or_default();
    b.types()?;
    b.names()?;
    b.tables()?;
    b.columns(reached < Stage::Filled);
    if reached < Stage::Filled {
        b.rows();
        b.tasks.push(Task::Reached(Stage::Filled));
    }
    b.functions();
    if let Some(sql) = m.run.as_ref().filter(|_| reached < Stage::Ran) {
        b.indexes(true);
        b.tasks.push(Task::Run {
            sql: sql.clone(),
            after: false,
        });
    }
    b.indexes(false);
    b.settle();
    b.keys();
    b.rest();
    if reached < Stage::Ran {
        if let Some(sql) = &m.after {
            b.tasks.push(Task::Run {
                sql: sql.clone(),
                after: true,
            });
        }
        b.tasks.push(Task::Reached(Stage::Ran));
    }
    if reached < Stage::Both {
        b.follow();
        b.tasks.push(Task::Reached(Stage::Both));
    }
    Ok(b.tasks)
}

impl<'a> Begin<'a> {
    fn types(&mut self) -> Result<()> {
        let (y, live) = (&self.y, &self.live);
        let mut new = Schema::default();
        let has = |name: &str| live.schemas.iter().any(|s| s.name == name);
        new.schemas = y
            .schemas
            .iter()
            .filter(|s| !has(&s.name))
            .cloned()
            .collect();
        let has = |name: &str| live.extensions.iter().any(|s| s.name == name);
        let extensions = y.extensions.iter().filter(|s| !has(&s.name));
        new.extensions = extensions.cloned().collect();
        let mut words = Vec::new();
        for e in &y.enums {
            let mut e = e.clone();
            if self.m.words.contains(&e.name) {
                e.name.name = aside(&e.name.name);
            }
            match live.find_enum(&e.name) {
                None => new.enums.push(e),
                Some(was) if grows(was, &e) => {
                    for (i, word) in e.values.iter().enumerate() {
                        if !was.values.contains(word) {
                            let next = e.values[i + 1..].iter();
                            words.push(Task::Word {
                                of: e.name.clone(),
                                word: word.clone(),
                                before: next.clone().find(|w| was.values.contains(w)).cloned(),
                            });
                        }
                    }
                }
                Some(_) => {}
            }
        }
        let mut changes = Vec::new();
        for d in &y.domains {
            match live.find_domain(&d.name) {
                None => new.domains.push(d.clone()),
                Some(was) if was.ty != d.ty => bail!(
                    Incompatible,
                    "{}: the type of a domain has changed, and drain cannot do that while it is in use",
                    d.name
                ),
                Some(was) if was != d => changes.push(Change::ChangeDomain {
                    from: Box::new(was.clone()),
                    to: Box::new(d.clone()),
                    tighter: false,
                }),
                Some(_) => {}
            }
        }
        let mut first = Vec::new();
        make(new, &mut first);
        first.append(&mut changes);
        short(first, &mut self.tasks);
        self.tasks.append(&mut words);
        Ok(())
    }

    fn window(&self, m: &Moved) -> Option<Change> {
        // If the name has a new meaning, it cannot have the old one too.
        let taken =
            self.y.table(&m.from).is_some() || self.y.views.iter().any(|v| v.name == m.from);
        let columns = m.links.iter().filter_map(|l| l.from.clone());
        (m.from != m.to && !taken).then(|| Change::Window {
            name: m.from.clone(),
            of: m.to.clone(),
            columns: columns.collect(),
        })
    }

    /// Tables that have another name now. The old one leads to them as well.
    fn names(&mut self) -> Result<()> {
        for m in self.m.tables.iter().filter(|m| m.from != m.to) {
            if self.live.table(&m.from).is_none() {
                continue;
            }
            let mut changes = Vec::new();
            // A view of the other form may have the name, as it is there for old programs.
            if self.live.views.iter().any(|v| v.name == m.to) {
                let mut taken: HashSet<Name> = HashSet::from([m.to.clone()]);
                let read = readers(&self.live, &taken).into_iter().cloned();
                let read: Vec<View> = read.collect();
                taken.extend(read.iter().map(|v| v.name.clone()));
                let views = views_in_order(&self.live).into_iter().rev();
                let views = views.filter(|v| taken.contains(&v.name));
                changes.extend(views.map(|v| Change::DropView(Box::new(v.clone()))));
                self.live.views.retain(|v| !taken.contains(&v.name));
            }
            changes.push(Change::RenameTable {
                from: m.from.clone(),
                to: m.to.clone(),
            });
            changes.extend(self.window(m));
            let found = self.live.tables.iter_mut().find(|t| t.name == m.from);
            if let Some(t) = found {
                t.name = m.to.clone();
            }
            short(changes, &mut self.tasks);
        }
        // What is said about a table is said about the one with the new name.
        let names: HashMap<Name, Name> = self
            .m
            .tables
            .iter()
            .map(|m| (m.from.clone(), m.to.clone()))
            .collect();
        for s in [&mut self.x, &mut self.live] {
            for t in &mut s.tables {
                for k in &mut t.foreign_keys {
                    if let Some(new) = names.get(&k.table) {
                        k.table = new.clone();
                    }
                }
            }
            for t in &mut s.triggers {
                if let Some(new) = names.get(&t.on) {
                    t.on = new.clone();
                }
            }
        }
        Ok(())
    }

    /// Whether something can only be made when the new form is the only one.
    fn waits(&self, sql: &str) -> bool {
        mentions(sql, self.later.iter().map(String::as_str))
    }

    fn tables(&mut self) -> Result<()> {
        let mut new = Schema::default();
        for s in &self.y.sequences {
            if !self.live.sequences.iter().any(|l| l.name == s.name) {
                new.sequences.push(Sequence {
                    owned_by: None,
                    ..s.clone()
                });
            }
        }
        for f in &self.y.functions {
            let there = self.live.functions.iter().any(|l| same_function(l, f));
            if !there && !self.waits(&f.definition) {
                new.functions.push(f.clone());
            }
        }
        for o in self.y.other.iter().filter(|o| is_early(o)) {
            if !self
                .live
                .other
                .iter()
                .any(|l| l.kind == o.kind && l.name == o.name)
            {
                new.other.push(o.clone());
            }
        }
        for name in &self.m.fresh {
            if self.live.table(name).is_some() {
                continue;
            }
            let Some(t) = self.y.table(name) else {
                continue;
            };
            let mut t = t.clone();
            t.foreign_keys.clear();
            for c in &mut t.columns {
                c.ty = self.m.type_beside(&c.ty);
            }
            new.tables.push(t);
        }
        let mut changes = Vec::new();
        make(new, &mut changes);
        short(changes, &mut self.tasks);
        Ok(())
    }

    fn of(&self, m: &Moved) -> Option<(&Table, &Table, &Table)> {
        let x = self.x.table(&m.from)?;
        Some((x, self.y.table(&m.to)?, self.live.table(&m.to)?))
    }

    fn columns(&mut self, filling: bool) {
        for m in &self.m.tables {
            let Some((a, b, l)) = self.of(m) else {
                continue;
            };
            let mut changes = Vec::new();
            for link in &m.links {
                self.column(m, link, (a, b, l), &mut changes);
            }
            self.looser(m, (a, b, l), &mut changes);
            if b.options != l.options {
                changes.push(Change::Options {
                    table: m.to.clone(),
                    from: l.options.clone(),
                    to: b.options.clone(),
                });
            }
            if filling && let Some(follow) = self.followed(m, true) {
                changes.push(Change::Follow(Box::new(follow)));
            }
            short(changes, &mut self.tasks);
        }
    }

    fn column(
        &self,
        m: &Moved,
        link: &Link,
        (a, b, l): (&Table, &Table, &Table),
        changes: &mut Vec<Change>,
    ) {
        let table = &m.to;
        let was = link.from.as_ref().and_then(|c| a.column(c));
        let is = link.to.as_ref().and_then(|c| b.column(c));
        let now = |name: &str| l.column(name);
        if let (true, Some(c)) = (link.comes(), is)
            && now(&link.beside).is_none()
        {
            let first = self.first(link, c);
            let mut column = c.clone();
            column.name = link.beside.clone();
            column.ty = self.m.type_beside(&c.ty);
            let names = m.beside();
            if let Some(computed) = &mut column.computed {
                computed.expression = renamed(&computed.expression, &names);
            }
            column.nullable = c.nullable || (first.is_none() && c.computed.is_none());
            if link.from.is_some() {
                column.auto = None;
            }
            if let Some(auto) = &mut column.auto {
                // It counts under another name until all rows have a number.
                auto.kind = AutoKind::Serial;
                auto.sequence.name = aside(&auto.sequence.name);
            }
            if link.up.is_some() || link.in_run {
                column.default = None;
            }
            changes.push(Change::AddColumn {
                table: table.clone(),
                column: Box::new(column),
                first,
            });
        }
        if let (true, Some(was)) = (link.goes(), was) {
            let of_key = a.primary_key.as_ref();
            let of_key = of_key.is_some_and(|k| k.columns.contains(&was.name));
            let given = was.default.is_some() || was.auto.is_some() || was.computed.is_some();
            let strict = now(&was.name).is_some_and(|n| !n.nullable);
            if strict && !of_key && !given {
                changes.push(Change::Allow {
                    table: table.clone(),
                    column: was.name.clone(),
                });
            }
        }
        if let (true, Some(was), Some(is)) = (link.stays(), was, is) {
            let Some(now) = now(&was.name) else {
                return;
            };
            let column = &was.name;
            if now.ty != is.ty && self.can.widens(&was.ty, &is.ty) {
                // Views have the type of what they read.
                let read = readers(&self.live, &HashSet::from([table.clone()]));
                let views = read.iter().rev().map(|v| (*v).clone());
                changes.extend(views.map(|v| Change::DropView(Box::new(v))));
                let window = self.window(m);
                changes.extend(window.as_ref().map(|_| Change::CloseWindow(m.from.clone())));
                changes.push(Change::ChangeType {
                    table: table.clone(),
                    column: column.clone(),
                    ty: is.ty.clone(),
                });
                changes.extend(window);
                let again = Schema {
                    views: read.into_iter().cloned().collect(),
                    ..Schema::default()
                };
                make(again, changes);
            }
            if !now.nullable && is.nullable {
                changes.push(Change::Allow {
                    table: table.clone(),
                    column: column.clone(),
                });
            }
            if is.default.is_some() && !same_value(&now.default, &is.default) {
                changes.push(Change::Default {
                    table: table.clone(),
                    column: column.clone(),
                    value: is.default.clone(),
                });
            }
        }
    }

    /// What all rows of a new column can have at once.
    fn first(&self, link: &Link, c: &Column) -> Option<String> {
        let filled = link.from.is_some() || link.up.is_some() || link.in_run;
        if filled || c.auto.is_some() || self.m.remembers {
            return None;
        }
        let value = match &link.old_rows {
            Some(sql) => sql.clone(),
            None => value_sql(c.default.as_ref()?),
        };
        self.can.at_once(&value).then_some(value)
    }

    /// Rules that the new form has not, or not any more in the same way.
    fn looser(&self, m: &Moved, (a, b, l): (&Table, &Table, &Table), changes: &mut Vec<Change>) {
        let beside = m.beside();
        // What the other programs write gets here as it is, and its column has such a rule too.
        let same_value = || {
            let links = m.links.iter().filter(|l| l.goes());
            let links = links.filter(|l| matches!(l.down, Some(How::Same)));
            links.filter_map(|l| l.from.as_deref())
        };
        for c in &a.checks {
            let now = l
                .checks
                .iter()
                .any(|n| n.name == c.name && rule_shape(n) == rule_shape(c));
            let new = b.checks.iter().find(|n| n.name == c.name);
            let new = new.map(|n| check_as(n, &beside));
            let same = new.as_ref().is_some_and(|n| rule_shape(n) == rule_shape(c));
            if !now || same || mentions(&c.expression, same_value()) {
                continue;
            }
            changes.push(Change::DropRule {
                table: m.to.clone(),
                name: c.name.clone(),
            });
            // Until only one is left, a row has to keep to one of both.
            if let Some(new) = new {
                changes.push(Change::AddRule {
                    table: m.to.clone(),
                    rule: Rule::Check(Check {
                        name: aside(&format!("either_{}", c.name)),
                        expression: format!("({}) OR ({})", c.expression, new.expression),
                        not_valid: true,
                        ..c.clone()
                    }),
                });
            }
        }
    }

    fn rows(&mut self) {
        let fresh = self.m.fresh.iter().cloned();
        self.tasks.extend(fresh.map(Task::Bring));
        for m in &self.m.tables {
            if let Some(fill) = self.fill(m) {
                self.tasks.push(Task::Fill(Box::new(fill)));
            }
        }
    }

    fn fill(&self, m: &Moved) -> Option<Fill> {
        let (a, b, _) = self.of(m)?;
        let mut columns = Vec::new();
        for link in &m.links {
            let Some(c) = link.to.as_ref().and_then(|c| b.column(c)) else {
                continue;
            };
            let filled = link.comes() && c.computed.is_none() && self.first(link, c).is_none();
            if !filled && link.misfit.is_none() {
                continue;
            }
            let value = match (&link.up, &link.from) {
                (Some(How::By(sql)), _) => Given::Sql(sql.clone()),
                (Some(How::Same), Some(from)) => {
                    let ty = a.column(from).map(|c| c.ty.clone());
                    Given::Same(from.clone(), ty.unwrap_or(c.ty.clone()))
                }
                _ => match (&link.old_rows, &c.auto, &c.default) {
                    _ if link.in_run => Given::Nothing,
                    (Some(sql), _, _) => Given::Sql(sql.clone()),
                    (_, Some(auto), _) => {
                        Given::Number(Name::new(&auto.sequence.schema, aside(&auto.sequence.name)))
                    }
                    (_, _, Some(value)) => Given::Sql(value_sql(value)),
                    _ => Given::Nothing,
                },
            };
            let mut depends: Vec<String> = link.from.iter().cloned().collect();
            if let Given::Sql(sql) = &value {
                let named = text::names(sql);
                depends = a
                    .columns
                    .iter()
                    .map(|c| c.name.clone())
                    .filter(|c| named.contains(c))
                    .collect();
            }
            // A way back that says how the old value comes from the new one.
            if depends.is_empty() && link.from.is_none() {
                for other in m.links.iter().filter(|o| o.goes()) {
                    if let Some(How::By(sql)) = &other.down
                        && mentions(sql, link.to.as_deref().into_iter())
                    {
                        depends.extend(other.from.clone());
                    }
                }
            }
            columns.push(Filled {
                column: link.beside.clone(),
                name: c.name.clone(),
                ty: self.m.type_beside(&c.ty),
                value,
                misfit: link.misfit.clone().filter(|_| link.stays()),
                depends,
                target: b
                    .foreign_keys
                    .iter()
                    .filter(|k| k.columns.len() == 1 && k.columns[0] == c.name)
                    .map(|k| key_beside(self.m, b, k))
                    .find_map(|k| Some((k.table.clone(), k.target.first()?.clone()))),
            });
        }
        (!columns.is_empty()).then(|| Fill {
            table: m.to.clone(),
            columns,
        })
    }

    /// What has to be kept in step in a table, if anything is.
    fn followed(&self, m: &Moved, filling: bool) -> Option<Follow> {
        let (a, b, _) = self.of(m)?;
        let filled = match filling {
            true => self.fill(m).map(|f| f.columns).unwrap_or_default(),
            false => Vec::new(),
        };
        let mut links = Vec::new();
        for link in &m.links {
            let value = filled.iter().find(|f| f.column == link.beside);
            let old_rows = value.and_then(|f| match &f.value {
                Given::Sql(sql) if link.up.is_none() => Some(sql.clone()),
                _ => None,
            });
            if !link.is_followed() && old_rows.is_none() {
                continue;
            }
            let from = link.from.as_ref().and_then(|c| a.column(c));
            let to = link.to.as_ref().and_then(|c| b.column(c));
            let default = |c: Option<&Column>| c?.default.as_ref().map(value_sql);
            links.push(Linked {
                from: from.map(|c| c.ty.clone()),
                to: to.map(|c| self.m.type_beside(&c.ty)),
                default: default(to).filter(|_| link.up.is_some()),
                old_rows,
                link: link.clone(),
            });
        }
        if links.is_empty() {
            return None;
        }
        let formula = |c: &Column| c.computed.as_ref().map(|x| x.expression.clone());
        let from = a.columns.iter();
        let from = from.map(|c| (c.name.clone(), c.name.clone(), formula(c)));
        let beside = m.beside();
        let to = b.columns.iter();
        let to = to.map(|c| (c.name.clone(), word(&beside, &c.name), formula(c)));
        Some(Follow {
            table: m.to.clone(),
            from: from.collect(),
            to: to.collect(),
            links,
            filling,
        })
    }

    /// Indexes of the new form, and keys as far as their names are free.
    fn indexes(&mut self, early: bool) {
        let taken = relations(&self.live);
        let mut tasks = Vec::new();
        for m in &self.m.tables {
            let Some((a, b, l)) = self.of(m) else {
                continue;
            };
            let beside = m.beside();
            let there = indexes(l);
            for (index, used) in indexes(b) {
                let wanted = index_as(&index, &beside);
                if early && !wanted.unique {
                    continue;
                }
                let same = |(i, u): &&(Index, Use)| {
                    shape(i) == shape(&wanted) && (*u == Use::Alone || used != Use::Alone)
                };
                if there.iter().any(|x| same(&x)) {
                    continue;
                }
                let name = Name::new(&m.to.schema, &index.name);
                let is_taken =
                    taken.contains(&name) || a.primary_key.iter().any(|k| k.name == index.name);
                let wanted = Index {
                    name: match is_taken {
                        true => aside(&index.name),
                        false => index.name.clone(),
                    },
                    ..wanted
                };
                if there.iter().any(|(i, _)| i.name == wanted.name) {
                    continue;
                }
                let (table, name) = (m.to.clone(), wanted.name.clone());
                tasks.push(Task::Build {
                    table: table.clone(),
                    index: wanted,
                    early,
                });
                // A first key needs columns that are never empty, so it comes last.
                if let (Use::Unique(key), false, false) = (&used, early, is_taken) {
                    tasks.push(Task::Short(vec![Change::Promote {
                        table,
                        index: name,
                        key: Key {
                            columns: words(&beside, &key.columns),
                            include: words(&beside, &key.include),
                            ..key.clone()
                        },
                        primary: false,
                    }]));
                }
            }
        }
        self.tasks.append(&mut tasks);
    }

    /// New columns that always have a value, whoever writes, are strict from now on.
    fn settle(&mut self) {
        let mut tasks = Vec::new();
        for m in &self.m.tables {
            let Some((_, b, l)) = self.of(m) else {
                continue;
            };
            for link in m.links.iter().filter(|l| l.comes() && l.from.is_none()) {
                let Some(c) = link.to.as_ref().and_then(|c| b.column(c)) else {
                    continue;
                };
                let open = match l.column(&link.beside) {
                    Some(now) => now.nullable,
                    None => self.first(link, c).is_none(),
                };
                let given = c.default.is_some() && link.up.is_none() && !link.in_run;
                if !c.nullable && given && open {
                    require(&m.to, &link.beside, l, &mut tasks);
                }
            }
            // So are rules about nothing but such columns.
            let sure = |name: &str| {
                let link = m.link_to(name);
                link.is_some_and(|l| l.comes() && !l.is_followed() && l.from.is_none() && !l.in_run)
            };
            for c in &b.checks {
                let there = l.checks.iter().any(|n| n.name == c.name);
                let named = text::names(&c.expression);
                let mut about = b
                    .columns
                    .iter()
                    .filter(|x| named.contains(&x.name))
                    .peekable();
                if there || about.peek().is_none() || !about.all(|x| sure(&x.name)) {
                    continue;
                }
                if m.links.iter().any(|l| {
                    l.from
                        .as_ref()
                        .is_some_and(|f| named.contains(f) && !l.stays())
                }) {
                    continue;
                }
                add_rule(
                    &m.to,
                    Rule::Check(check_as(c, &m.beside())),
                    c.not_valid,
                    &mut tasks,
                );
            }
        }
        self.tasks.append(&mut tasks);
    }

    /// Foreign keys. One that only makes the old form stricter comes in the end.
    fn keys(&mut self) {
        let mut tasks = Vec::new();
        for t in &self.y.tables {
            let Some(l) = self.live.table(&t.name).or_else(|| {
                let fresh = self.m.fresh.contains(&t.name);
                fresh.then_some(t)
            }) else {
                continue;
            };
            let m = self.m.moved_to(&t.name);
            let fresh = m.is_none() && self.live.table(&t.name).is_none();
            for k in &t.foreign_keys {
                let wanted = key_beside(self.m, t, k);
                let same = |n: &ForeignKey| key_shape(n) == key_shape(&wanted);
                if !fresh && l.foreign_keys.iter().any(same) {
                    continue;
                }
                let known = |c: &String| m.and_then(|m| m.link_to(c)).is_some_and(Link::stays);
                let acts = |a: Action| !matches!(a, Action::NoAction | Action::Restrict);
                let stricter =
                    k.columns.iter().all(known) && !acts(k.on_delete) && !acts(k.on_update);
                if stricter && m.is_some() {
                    continue;
                }
                let taken = !fresh && l.foreign_keys.iter().any(|n| n.name == k.name);
                let name = if taken {
                    aside(&k.name)
                } else {
                    k.name.clone()
                };
                if !fresh && l.foreign_keys.iter().any(|n| n.name == name) {
                    continue;
                }
                let rule = Rule::ForeignKey(ForeignKey { name, ..wanted });
                add_rule(&t.name, rule, k.not_valid, &mut tasks);
            }
        }
        self.tasks.append(&mut tasks);
    }

    /// Functions with new insides, triggers, views, and all else that is new.
    /// Functions that both forms have under one name. SQL of the step counts on the new one.
    fn functions(&mut self) {
        let mut new = Schema::default();
        for f in &self.y.functions {
            let was = self.live.functions.iter().find(|l| same_function(l, f));
            if let Some(was) = was
                && !alike::same_function(was, f)
                && returns(was) == returns(f)
                && !self.waits(&f.definition)
            {
                new.functions.push(f.clone());
            }
        }
        let mut changes = Vec::new();
        make(new, &mut changes);
        short(changes, &mut self.tasks);
    }

    fn rest(&mut self) {
        let mut new = Schema::default();
        for t in &self.y.triggers {
            let there = self
                .live
                .triggers
                .iter()
                .any(|l| l.on == t.on && l.name == t.name);
            if !there && !self.waits(&t.definition) {
                new.triggers.push(t.clone());
            }
        }
        for v in &self.y.views {
            let there = self.live.views.iter().any(|l| l.name == v.name)
                || self.m.tables.iter().any(|m| m.from == v.name);
            if !there && !self.waits(&v.definition) {
                match v.materialized {
                    true => self.tasks.push(Task::Hold(Box::new(v.clone()))),
                    false => new.views.push(v.clone()),
                }
            }
        }
        for o in self.y.other.iter().filter(|o| !is_early(o)) {
            let there = self
                .live
                .other
                .iter()
                .any(|l| l.kind == o.kind && l.name == o.name);
            if !there && !self.waits(&o.definition) {
                new.other.push(o.clone());
            }
        }
        let mut changes = Vec::new();
        make(new, &mut changes);
        short(changes, &mut self.tasks);
    }

    fn follow(&mut self) {
        let mut tasks = Vec::new();
        for m in &self.m.tables {
            let change = match self.followed(m, false) {
                Some(follow) => Change::Follow(Box::new(follow)),
                None if self.followed(m, true).is_some() => Change::Unfollow(m.to.clone()),
                None => continue,
            };
            tasks.push(Task::Short(vec![change]));
        }
        self.tasks.append(&mut tasks);
    }
}

/// A foreign key with the names that columns have while both forms are there.
fn key_beside(m: &Move, t: &Table, k: &ForeignKey) -> ForeignKey {
    let of = |table: &Name| m.moved_to(table).map(Moved::beside).unwrap_or_default();
    let (own, other) = (of(&t.name), of(&k.table));
    ForeignKey {
        columns: words(&own, &k.columns),
        target: words(&other, &k.target),
        on_delete_columns: words(&own, &k.on_delete_columns),
        ..k.clone()
    }
}

/// Adds a rule for new rows, and then looks at the others while programs go on.
fn add_rule(table: &Name, rule: Rule, unproven: bool, tasks: &mut Vec<Task>) {
    let name = rule.name().to_string();
    tasks.push(Task::Short(vec![Change::AddRule {
        table: table.clone(),
        rule,
    }]));
    if !unproven {
        tasks.push(Task::Prove {
            table: table.clone(),
            rule: name,
        });
    }
}

/// The name of the rule that shows that a column is never empty.
fn filled(column: &str) -> String {
    aside(&format!("filled_{column}"))
}

/// Makes sure that a column is never empty, without a look at all rows in the end.
fn require(table: &Name, column: &str, live: &Table, tasks: &mut Vec<Task>) {
    prove_filled(table, column, live, tasks);
    tasks.push(Task::Short(vec![
        Change::Require {
            table: table.clone(),
            column: column.into(),
        },
        Change::DropRule {
            table: table.clone(),
            name: filled(column),
        },
    ]));
}

fn prove_filled(table: &Name, column: &str, live: &Table, tasks: &mut Vec<Task>) {
    let name = filled(column);
    let there = live.checks.iter().find(|c| c.name == name);
    if there.is_none() {
        tasks.push(Task::Short(vec![Change::AddRule {
            table: table.clone(),
            rule: Rule::Filled {
                name: name.clone(),
                column: column.into(),
            },
        }]));
    }
    if there.is_none_or(|c| c.not_valid) {
        tasks.push(Task::Prove {
            table: table.clone(),
            rule: name,
        });
    }
}

// ----------------------------------------------------------------------------- end

/// Which form is left in the end, and how its parts are called now.
struct Ends<'a> {
    goal: Schema,
    live: Schema,
    m: &'a Move,
    /// The move is taken back: the form it began with is the one that stays.
    undone: bool,
}

/// A column that could not get the type of the goal without a look at its rows.
pub type Left = (Name, String);

/// What [`end`] has to do.
#[derive(Debug, Default)]
pub struct End {
    /// While both forms are there.
    pub before: Vec<Task>,
    /// Leaves one form, in one moment.
    pub switch: Vec<Change>,
    pub after: Vec<Task>,
    /// These need a move of their own.
    pub left: Vec<Left>,
    /// Columns and tables that go with their values.
    pub gone: Vec<(Name, Option<String>)>,
}

impl End {
    /// Programs that know only the other form would not notice.
    pub fn is_silent(&self) -> bool {
        self.before.is_empty() && self.after.is_empty() && self.switch.iter().all(Change::is_silent)
    }
}

/// Leaves only one form: the one to come, or the one before if the move is `undone`.
pub fn end(m: &Move, live: &Schema, undone: bool) -> Result<End> {
    let goal = if undone { &m.from } else { &m.to };
    let ends = Ends {
        goal: silent(goal),
        live: silent(live),
        m,
        undone,
    };
    let mut end = ends.plan()?;
    let (from, to) = (Box::new(live.clone()), Box::new(goal.clone()));
    end.switch.push(Change::Comments { from, to });
    Ok(end)
}

impl Ends<'_> {
    /// How a table of the goal is called now.
    fn live_name(&self, goal: &Name) -> Name {
        let moved = self.m.tables.iter();
        let found = moved.into_iter().find(|m| match self.undone {
            true => m.from == *goal,
            false => m.to == *goal,
        });
        match found {
            Some(m) if self.live.table(&m.to).is_some() => m.to.clone(),
            _ => goal.clone(),
        }
    }

    fn goal_name(&self, live: &Name) -> Name {
        match self.m.moved_to(live) {
            Some(m) if self.undone => m.from.clone(),
            _ => live.clone(),
        }
    }

    /// How the columns of a table of the goal are called now.
    fn columns_now(&self, goal: &Name) -> HashMap<String, String> {
        let live = self.live_name(goal);
        let Some(m) = self.m.moved_to(&live) else {
            return HashMap::new();
        };
        let links = m.links.iter();
        let pairs = links.filter_map(|l| match self.undone {
            true => l.from.clone().map(|c| (c.clone(), c)),
            false => l.to.clone().map(|c| (c, l.beside.clone())),
        });
        pairs.collect()
    }

    fn type_now(&self, ty: &Type) -> Type {
        match self.undone {
            true => ty.clone(),
            false => self.m.type_beside(ty),
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one list, in the order in which it is done"
    )]
    fn plan(&self) -> Result<End> {
        let mut end = End::default();
        let taken = relations(&self.live);
        // In the order of the switch.
        let (mut drop_rules, mut drop_keys) = (Vec::new(), Vec::new());
        let (mut drop_columns, mut rename_columns) = (Vec::new(), Vec::new());
        let (mut rename_tables, mut settle, mut names) = (Vec::new(), Vec::new(), Vec::new());
        let mut others = Vec::new();
        let (mut follows, mut windows) = (Vec::new(), Vec::new());
        // Tables whose columns are not what they were: views have to be made again.
        let mut touched: HashSet<Name> = HashSet::new();
        for m in self.m.tables.iter().filter(|m| m.from != m.to) {
            if self.live.views.iter().any(|v| v.name == m.from) && self.live.table(&m.to).is_some()
            {
                windows.push(Change::CloseWindow(m.from.clone()));
            }
        }
        for t in &self.live.triggers {
            if is_own(&t.name) {
                follows.push(Change::Unfollow(t.on.clone()));
            }
        }
        for g in &self.goal.tables {
            let now = self.live_name(&g.name);
            let Some(l) = self.live.table(&now) else {
                let e = err!(Conflict, "the database has no table {}", g.name);
                return Err(e.with_hint("somebody has changed it by hand"));
            };
            let own = self.columns_now(&g.name);
            let own: Names = own.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
            let of = || now.clone();
            if now != g.name {
                rename_tables.push(Change::RenameTable {
                    from: now.clone(),
                    to: g.name.clone(),
                });
            }

            // Columns
            let kept: HashMap<String, &Column> =
                g.columns.iter().map(|c| (word(&own, &c.name), c)).collect();
            for c in l.columns.iter().filter(|c| !kept.contains_key(&c.name)) {
                touched.insert(now.clone());
                let used = self.m.moved_to(&now).and_then(|m| match self.undone {
                    true => m.links.iter().find(|l| l.comes() && l.beside == c.name),
                    false => m.link_from(&c.name),
                });
                if used.is_some() {
                    end.gone.push((g.name.clone(), Some(c.name.clone())));
                }
                drop_columns.push(Change::DropColumn {
                    table: of(),
                    column: c.name.clone(),
                });
            }
            for c in &g.columns {
                let name = word(&own, &c.name);
                let Some(is) = l.column(&name) else {
                    let e = err!(Conflict, "{} has no column {name}", g.name);
                    return Err(e.with_hint("somebody has changed it by hand"));
                };
                if name != c.name {
                    touched.insert(now.clone());
                    rename_columns.push(Change::RenameColumn {
                        table: of(),
                        from: name.clone(),
                        to: c.name.clone(),
                    });
                }
                if is.ty != self.type_now(&c.ty) {
                    end.left.push((g.name.clone(), c.name.clone()));
                }
                let (table, column) = (g.name.clone(), c.name.clone());
                if is.nullable && !c.nullable && c.computed.is_none() {
                    prove_filled(&now, &name, l, &mut end.before);
                    settle.push(Change::Require { table, column });
                } else if !is.nullable && c.nullable {
                    settle.push(Change::Allow { table, column });
                }
                let (table, column) = (g.name.clone(), c.name.clone());
                let moved = self.m.moved_to(&now).filter(|_| !self.undone);
                let link = moved.and_then(|m| m.link_to(&c.name));
                // The one that counted for the column that goes.
                let before = link
                    .filter(|l| !l.stays())
                    .and_then(|link| l.column(link.from.as_ref()?))
                    .and_then(|c| c.auto.clone());
                let auto = is.auto.clone().or(before);
                if is.auto != c.auto {
                    settle.push(Change::Count {
                        table,
                        column,
                        from: auto,
                        to: c.auto.clone(),
                    });
                } else if !same_value(&is.default, &c.default) && c.computed.is_none() {
                    settle.push(Change::Default {
                        table,
                        column,
                        value: c.default.clone(),
                    });
                }
            }

            // Keys and indexes
            let there = indexes(l);
            let wanted = indexes(g);
            let mut used: HashSet<&str> = HashSet::new();
            let mut open = Vec::new();
            for (index, kind) in &wanted {
                let shaped = shape(&index_as(index, &own));
                let fits = |(i, u): &&(Index, Use)| {
                    shape(i) == shaped
                        && match (kind, u) {
                            (Use::Alone, u) => *u == Use::Alone,
                            (Use::Primary(_), Use::Primary(_)) => true,
                            (Use::Unique(a), Use::Unique(b)) => a.timing == b.timing,
                            (_, u) => *u == Use::Alone,
                        }
                };
                let mut all = there.iter().filter(|x| !used.contains(&*x.0.name));
                let found = all
                    .clone()
                    .find(|x| x.0.name == index.name && fits(x))
                    .or_else(|| {
                        // Not one that is wanted under its own name.
                        all.find(|x| fits(x) && !wanted.iter().any(|(w, _)| w.name == x.0.name))
                    });
                match found {
                    Some((i, _)) => {
                        used.insert(&i.name);
                        open.push((index, kind, Some(i.name.clone())));
                    }
                    None => open.push((index, kind, None)),
                }
            }
            for (i, kind) in there.iter().filter(|(i, _)| !used.contains(&*i.name)) {
                drop_keys.push(match kind {
                    Use::Alone => Change::DropIndex(Name::new(&now.schema, &i.name)),
                    _ => Change::DropRule {
                        table: of(),
                        name: i.name.clone(),
                    },
                });
            }
            for (index, kind, found) in open {
                let is = found
                    .as_ref()
                    .and_then(|f| there.iter().find(|(i, _)| i.name == *f));
                let name = match &found {
                    Some(name) => name.clone(),
                    None => {
                        let full = Name::new(&now.schema, &index.name);
                        let name = match taken.contains(&full) {
                            true => aside(&index.name),
                            false => index.name.clone(),
                        };
                        end.before.push(Task::Build {
                            table: now.clone(),
                            index: Index {
                                name: name.clone(),
                                ..index_as(index, &own)
                            },
                            early: false,
                        });
                        name
                    }
                };
                let is_key = is.is_some_and(|(_, u)| *u != Use::Alone);
                match kind {
                    Use::Primary(key) | Use::Unique(key) if !is_key => {
                        names.push(Change::Promote {
                            table: g.name.clone(),
                            index: name,
                            key: key.clone(),
                            primary: matches!(kind, Use::Primary(_)),
                        });
                    }
                    Use::Primary(_) | Use::Unique(_) if name != index.name => {
                        names.push(Change::RenameRule {
                            table: g.name.clone(),
                            from: name,
                            to: index.name.clone(),
                        });
                    }
                    Use::Alone if name != index.name => names.push(Change::RenameIndex {
                        from: Name::new(&g.name.schema, name),
                        to: index.name.clone(),
                    }),
                    _ => {}
                }
            }

            // Rules
            let mut kept: HashSet<&str> = HashSet::new();
            let mut rule = |name: &str,
                            same: bool,
                            other: bool,
                            valid: bool,
                            rule: &dyn Fn(String) -> Rule| {
                // It is there, or has to be added under a name that is free.
                if same {
                    return;
                }
                let free = aside(name);
                let called = if other { free } else { name.to_string() };
                if !other || !l_has(l, &called) {
                    end.before.push(Task::Short(vec![Change::AddRule {
                        table: now.clone(),
                        rule: rule(called.clone()),
                    }]));
                }
                if valid && !(other && is_proved(l, &called)) {
                    end.before.push(Task::Prove {
                        table: now.clone(),
                        rule: called.clone(),
                    });
                }
                if called != name {
                    names.push(Change::RenameRule {
                        table: g.name.clone(),
                        from: called,
                        to: name.into(),
                    });
                }
            };
            for c in &g.checks {
                let want = check_as(c, &own);
                let is = l.checks.iter().find(|n| n.name == c.name);
                let same = is.is_some_and(|n| {
                    rule_shape(n) == rule_shape(&want) && (c.not_valid || !n.not_valid)
                });
                if same {
                    kept.insert(&c.name);
                }
                rule(&c.name, same, is.is_some(), !c.not_valid, &|name| {
                    Rule::Check(Check {
                        name,
                        ..want.clone()
                    })
                });
            }
            for c in &g.constraints {
                let want = Constraint {
                    definition: renamed(&c.definition, &own),
                    ..c.clone()
                };
                let is = l.constraints.iter().find(|n| n.name == c.name);
                let same = is.is_some_and(|n| form::constraint(n) == form::constraint(&want));
                if same {
                    kept.insert(&c.name);
                }
                rule(&c.name, same, is.is_some(), false, &|name| {
                    Rule::Other(Constraint {
                        name,
                        ..want.clone()
                    })
                });
            }
            let mut renames = Vec::new();
            for k in &g.foreign_keys {
                let others = self.columns_now(&k.table);
                let others: Names = others
                    .iter()
                    .map(|(a, b)| (a.as_str(), b.as_str()))
                    .collect();
                let want = ForeignKey {
                    columns: words(&own, &k.columns),
                    table: self.live_name(&k.table),
                    target: words(&others, &k.target),
                    on_delete_columns: words(&own, &k.on_delete_columns),
                    ..k.clone()
                };
                let fits = |n: &ForeignKey| {
                    key_shape(n) == key_shape(&want) && (k.not_valid || !n.not_valid)
                };
                let is = l.foreign_keys.iter().find(|n| n.name == k.name);
                let same = is.is_some_and(fits);
                // The same one may have been made under another name.
                let found = l
                    .foreign_keys
                    .iter()
                    .find(|n| fits(n) && !g.foreign_keys.iter().any(|w| w.name == n.name));
                match found {
                    _ if same => {
                        kept.insert(&k.name);
                    }
                    Some(n) => {
                        kept.insert(&n.name);
                        renames.push(Change::RenameRule {
                            table: g.name.clone(),
                            from: n.name.clone(),
                            to: k.name.clone(),
                        });
                        continue;
                    }
                    None => {}
                }
                rule(&k.name, same, is.is_some(), !k.not_valid, &|name| {
                    Rule::ForeignKey(ForeignKey {
                        name,
                        ..want.clone()
                    })
                });
            }
            names.extend(renames);
            let all = l.foreign_keys.iter().map(|k| &k.name);
            let all = all.chain(l.checks.iter().map(|c| &c.name));
            for name in all.chain(l.constraints.iter().map(|c| &c.name)) {
                if kept.contains(name.as_str()) {
                    continue;
                }
                // What was added under such a name for the goal stays.
                let pending = names.iter().any(|n| {
                    matches!(n, Change::RenameRule { table, from, .. } if *table == g.name && from == name)
                });
                if !pending {
                    drop_rules.push(Change::DropRule {
                        table: of(),
                        name: name.clone(),
                    });
                }
            }
            // Those that only show that no row is empty are not needed afterwards.
            for c in &g.columns {
                let name = word(&own, &c.name);
                let there = l.column(&name).is_some_and(|n| n.nullable);
                if there && !c.nullable && c.computed.is_none() {
                    others.push(Change::DropRule {
                        table: g.name.clone(),
                        name: filled(&name),
                    });
                    drop_rules.retain(|d| {
                        !matches!(d, Change::DropRule { table, name: n } if *table == now && *n == filled(&name))
                    });
                }
            }
            if g.options != l.options {
                others.push(Change::Options {
                    table: g.name.clone(),
                    from: l.options.clone(),
                    to: g.options.clone(),
                });
            }
            if g.unlogged != l.unlogged {
                end.after.push(Task::Short(vec![Change::Logged {
                    table: g.name.clone(),
                    logged: !g.unlogged,
                }]));
            }
        }

        // Tables that go.
        let mut drop_tables = Vec::new();
        for t in &self.live.tables {
            let goal = self.goal_name(&t.name);
            if self.goal.table(&goal).is_none() {
                touched.insert(t.name.clone());
                end.gone.push((t.name.clone(), None));
                drop_tables.push(t.name.clone());
                // Others may go earlier than what refers to them.
                for k in &t.foreign_keys {
                    drop_rules.push(Change::DropRule {
                        table: t.name.clone(),
                        name: k.name.clone(),
                    });
                }
            }
        }

        // What reads them, and runs in them.
        let mut new = Schema::default();
        let on_goal = |t: &Trigger| self.goal_name(&t.on);
        let mut drop_triggers = Vec::new();
        for t in self.live.triggers.iter().filter(|t| !is_own(&t.name)) {
            let goal = self.goal.triggers.iter();
            let found = goal
                .clone()
                .find(|g| g.on == on_goal(t) && g.name == t.name);
            let same = found.is_some_and(|g| trigger_shape(g) == trigger_shape(t));
            if !same && !drop_tables.contains(&t.on) {
                drop_triggers.push(Change::DropTrigger {
                    on: t.on.clone(),
                    name: t.name.clone(),
                });
            }
        }
        for g in &self.goal.triggers {
            let mut live = self.live.triggers.iter();
            let same = live.any(|t| {
                on_goal(t) == g.on && t.name == g.name && trigger_shape(t) == trigger_shape(g)
            });
            if !same {
                new.triggers.push(g.clone());
            }
        }
        let closed = |v: &View| {
            windows
                .iter()
                .any(|w| matches!(w, Change::CloseWindow(name) if *name == v.name))
        };
        let depends: HashSet<Name> = readers(&self.live, &touched)
            .iter()
            .map(|v| v.name.clone())
            .collect();
        let changed = |v: &View| {
            let goal = self.goal.views.iter().find(|g| g.name == v.name);
            depends.contains(&v.name) || goal.is_none_or(|g| view_shape(g) != view_shape(v))
        };
        let mut dropped: HashSet<Name> = self
            .live
            .views
            .iter()
            .filter(|v| !closed(v) && changed(v))
            .map(|v| v.name.clone())
            .collect();
        let more = readers(&self.live, &dropped);
        dropped.extend(more.iter().filter(|v| !closed(v)).map(|v| v.name.clone()));
        let order = views_in_order(&self.live);
        let drop_views = order
            .into_iter()
            .rev()
            .filter(|v| dropped.contains(&v.name));
        let drop_views = drop_views.map(|v| Change::DropView(Box::new(v.clone())));
        let drop_views: Vec<Change> = drop_views.collect();
        for v in views_in_order(&self.goal) {
            let live = self.live.views.iter().find(|l| l.name == v.name);
            let there = live.is_some_and(|l| !closed(l)) && !dropped.contains(&v.name);
            if !there {
                match v.materialized {
                    true => end.after.push(Task::Hold(Box::new(v.clone()))),
                    false => new.views.push(v.clone()),
                }
            }
        }
        let (mut drop_functions, mut replaced) = (Vec::new(), Vec::new());
        let mut drop_first = Vec::new();
        // The rows of a table are a type, and a function may take it or return it.
        let of_gone = |f: &Function| {
            let types = mentioned(&format!("{} {}", f.arguments, returns(f)));
            types.iter().any(|n| drop_tables.contains(n))
        };
        for f in self.live.functions.iter().filter(|f| !is_own(&f.name.name)) {
            match self.goal.functions.iter().find(|g| same_function(g, f)) {
                None if of_gone(f) => drop_first.push(Change::DropFunction(f.clone())),
                None => drop_functions.push(Change::DropFunction(f.clone())),
                Some(g) if returns(g) != returns(f) => {
                    replaced.push(Change::DropFunction(f.clone()));
                }
                Some(_) => {}
            }
        }
        for g in &self.goal.functions {
            let mut live = self.live.functions.iter();
            if !live.any(|f| same_function(g, f) && alike::same_function(f, g)) {
                new.functions.push(g.clone());
            }
        }
        let mut drop_others = Vec::new();
        for o in &self.live.other {
            let found = self.goal.other.iter();
            let mut same = found.filter(|g| g.kind == o.kind && g.name == o.name);
            if !same.any(|g| alike::same_other(g, o)) {
                drop_others.push(Change::DropOther(o.clone()));
            }
        }
        for g in &self.goal.other {
            let mut live = self.live.other.iter();
            if !live.any(|o| o.kind == g.kind && o.name == g.name && alike::same_other(o, g)) {
                new.other.push(g.clone());
            }
        }

        // Types, and what else stands for itself.
        let (mut types, mut last) = (Vec::new(), Vec::new());
        for e in &self.live.enums {
            let real = self
                .m
                .words
                .iter()
                .find(|w| w.schema == e.name.schema && aside(&w.name) == e.name.name);
            match real {
                Some(real) if !self.undone => {
                    types.push(Change::DropWords(real.clone()));
                    types.push(Change::RenameWords {
                        from: e.name.clone(),
                        to: real.clone(),
                    });
                }
                _ if self.goal.find_enum(&e.name).is_none() => {
                    types.push(Change::DropWords(e.name.clone()));
                }
                _ => {}
            }
        }
        for g in &self.goal.domains {
            if let Some(l) = self.live.find_domain(&g.name)
                && l != g
            {
                end.before.push(Task::Short(vec![Change::ChangeDomain {
                    from: Box::new(l.clone()),
                    to: Box::new(g.clone()),
                    tighter: true,
                }]));
            }
        }
        for d in &self.live.domains {
            if self.goal.find_domain(&d.name).is_none() {
                last.push(Change::DropDomain(d.name.clone()));
            }
        }
        for g in &self.goal.sequences {
            match self.live.sequences.iter().find(|l| l.name == g.name) {
                Some(l) if l != g => others.push(Change::ChangeSequence(Box::new(g.clone()))),
                Some(_) => {}
                None => new.sequences.push(g.clone()),
            }
        }
        for s in self.live.sequences.iter().filter(|s| !is_own(&s.name.name)) {
            if !self.goal.sequences.iter().any(|g| g.name == s.name) {
                last.push(Change::DropSequence(s.name.clone()));
            }
        }
        for e in &self.live.extensions {
            if !self.goal.extensions.iter().any(|g| g.name == e.name) {
                last.push(Change::DropExtension(e.name.clone()));
            }
        }
        for s in &self.live.schemas {
            if !self.goal.schemas.iter().any(|g| g.name == s.name) {
                last.push(Change::DropSchema(s.name.clone()));
            }
        }

        let mut made = Vec::new();
        make(new, &mut made);
        let drop_tables = (!drop_tables.is_empty()).then_some(Change::DropTables(drop_tables));
        end.switch = follows
            .into_iter()
            .chain(drop_views)
            .chain(windows)
            .chain(drop_triggers)
            .chain(drop_others)
            .chain(drop_rules)
            .chain(drop_keys)
            .chain(drop_columns)
            .chain(drop_first)
            .chain(drop_tables)
            .chain(rename_columns)
            .chain(rename_tables)
            .chain(types)
            .chain(settle)
            .chain(names)
            .chain(others)
            .chain(replaced)
            .chain(made)
            .chain(drop_functions)
            .chain(last)
            .collect();
        Ok(end)
    }
}

fn is_proved(l: &Table, rule: &str) -> bool {
    let checks = l.checks.iter().map(|c| (&c.name, c.not_valid));
    let keys = l.foreign_keys.iter().map(|k| (&k.name, k.not_valid));
    checks.chain(keys).any(|(name, open)| name == rule && !open)
}

fn l_has(l: &Table, rule: &str) -> bool {
    l.checks.iter().any(|c| c.name == rule)
        || l.foreign_keys.iter().any(|c| c.name == rule)
        || l.constraints.iter().any(|c| c.name == rule)
}

/// New columns with several values that are made from a single one. If a program of the
/// version before writes that one, the others would be gone.
pub fn may_lose(m: &Move) -> Vec<String> {
    let several = |ty: &Type| ty.is_list() || matches!(ty, Type::Json | Type::Jsonb);
    let mut found = Vec::new();
    for t in &m.tables {
        let (Some(a), Some(b)) = (m.from.table(&t.from), m.to.table(&t.to)) else {
            continue;
        };
        for l in &t.links {
            let (Some(How::By(sql)), Some(name)) = (&l.up, &l.to) else {
                continue;
            };
            let gone = t.links.iter().filter(|l| l.goes());
            let gone = gone.filter_map(|l| a.column(l.from.as_deref()?));
            let mut of_one =
                gone.filter(|c| !several(&c.ty) && mentions(sql, std::iter::once(&*c.name)));
            let many = b.column(name).is_some_and(|c| several(&c.ty));
            if many && of_one.next().is_some() && !mentions(sql, std::iter::once(name.as_str())) {
                found.push(format!("{}.{name}", t.to));
            }
        }
    }
    found
}

/// Columns that go, in tables where no key says to which row an old value belongs.
pub fn keyless(m: &Move) -> Vec<String> {
    let mut found = Vec::new();
    for t in &m.tables {
        let keyed =
            |s: &Schema, name: &Name| s.table(name).is_some_and(|t| t.primary_key.is_some());
        if !keyed(&m.from, &t.from) || !keyed(&m.to, &t.to) {
            let gone = t
                .links
                .iter()
                .filter(|l| l.goes() && !matches!(l.down, Some(How::Same)));
            found.extend(gone.filter_map(|l| Some(format!("{}.{}", t.from, l.from.as_ref()?))));
        }
    }
    found
}

/// What is in a database that neither form has, and what is missing in both.
pub fn strange(m: &Move, live: &Schema) -> Vec<crate::schema::Change> {
    let names: HashMap<&Name, &Name> = m.tables.iter().map(|t| (&t.from, &t.to)).collect();
    let plain = |s: &Schema, rename: bool| {
        let mut s = silent(s);
        s.functions.retain(|f| !is_own(&f.name.name));
        s.triggers.retain(|t| !is_own(&t.name));
        s.enums.retain(|e| !is_own(&e.name.name));
        s.sequences.retain(|e| !is_own(&e.name.name));
        for t in &mut s.tables {
            if let (true, Some(new)) = (rename, names.get(&t.name)) {
                t.name = (*new).clone();
            }
            t.columns.retain(|c| !is_own(&c.name));
            for c in &mut t.columns {
                (c.nullable, c.default, c.auto) = (true, None, None);
            }
            t.uniques.retain(|k| !is_own(&k.name));
            t.checks.retain(|c| !is_own(&c.name));
            t.foreign_keys.retain(|k| !is_own(&k.name));
            t.indexes.retain(|i| !is_own(&i.name));
            t.options.clear();
            for c in &mut t.checks {
                c.not_valid = false;
            }
            for k in &mut t.foreign_keys {
                k.not_valid = false;
                if let (true, Some(new)) = (rename, names.get(&k.table)) {
                    k.table = (*new).clone();
                }
            }
        }
        for t in &mut s.triggers {
            if let (true, Some(new)) = (rename, names.get(&t.on)) {
                t.on = (*new).clone();
            }
            t.definition = trigger_shape(t);
        }
        let windows = m.tables.iter().filter(|t| t.from != t.to);
        let windows: HashSet<&Name> = windows.map(|t| &t.from).collect();
        s.views.retain(|v| !windows.contains(&v.name));
        s.sort();
        s
    };
    let now = plain(live, true);
    let (before, after) = (plain(&m.from, true), plain(&m.to, false));
    let key = |c: &crate::schema::Change| (c.kind.clone(), c.table.clone(), c.name.clone());
    let to: BTreeMap<_, _> = alike::changes(&after, &now)
        .into_iter()
        .map(|c| (key(&c), (c.before, c.after)))
        .collect();
    let mut all = alike::changes(&before, &now);
    // A unique index may not be a key yet, and a key may be made from an index.
    all.retain(|c| {
        let other = to.get(&key(c));
        // One rule takes the place of two that have the same name.
        let both = c.kind == "check" && c.after.is_none();
        other.is_some_and(|(was, after)| *after == c.after && (!both || *was == c.before))
    });
    all.retain(|c| {
        let index = |t: &Table| t.uniques.iter().any(|k| k.name == c.name);
        !(c.kind == "index" && after.tables.iter().any(index))
    });
    all
}
