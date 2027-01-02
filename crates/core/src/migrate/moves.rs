//! What becomes of each table and each column between two states of a schema.
//!
//! A way forward and a way back are the same: a [`Move`] leads from one form to another
//! one, and the step says how the values of both belong together. Nothing here knows
//! how a database does it. Values are SQL of a person, and only passed on.

use crate::error::{Result, bail, err};
use crate::schema::steps::{Answer, Step, What, words_of};
use crate::schema::text::{self, Kind, quote};
use crate::schema::*;
use std::collections::{HashMap, HashSet};

/// Everything that drain makes for the time of a migration begins with this.
pub const OWN: &str = "drain_";

/// The longest name that all databases have room for, in bytes.
const LONGEST: usize = 63;

/// A name for the time in which the right one is taken.
pub fn aside(name: &str) -> String {
    let long = format!("{OWN}{name}");
    if long.len() <= LONGEST {
        return long;
    }
    let mark = blake3::hash(name.as_bytes()).to_hex();
    let mut end = LONGEST - 9;
    while !long.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}_{}", &long[..end], &mark[..8])
}

/// What only some databases can do with a table that is in use.
pub trait Abilities {
    /// A column can get this type without a look at its rows.
    fn widens(&self, from: &Type, to: &Type) -> bool;

    /// A new column has this value in all rows at once.
    fn at_once(&self, value: &str) -> bool;
}

/// How a value comes from the other form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum How {
    /// It is the same one, maybe in another type.
    Same,
    /// What a person has written, over the row in the other form.
    By(String),
}

/// Rows whose value is not one of the other form.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Misfit {
    /// Those without a value.
    pub nothing: bool,
    /// Those with one of these words.
    pub words: Vec<String>,
}

/// A column in both forms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Link {
    /// Its name in the form that is left.
    pub from: Option<String>,
    /// Its name in the form to come.
    pub to: Option<String>,
    /// How it is called as long as both are there.
    pub beside: String,
    /// The value in the form to come, and the way back.
    pub up: Option<How>,
    pub down: Option<How>,
    /// What only rows get that are there already.
    pub old_rows: Option<String>,
    /// SQL of the step gives it a value.
    pub in_run: bool,
    /// It stays one column. Only these rows get what `up` says.
    pub misfit: Option<Misfit>,
    /// The other way around: such rows were changed, and get back what they had.
    pub mended: Option<(Misfit, String)>,
}

impl Link {
    /// The same column is in both forms.
    pub fn stays(&self) -> bool {
        self.from.is_some() && self.to.is_some() && self.from.as_ref() == Some(&self.beside)
    }

    /// Both forms have a column for the same thing, and there are two of them for now.
    pub fn is_pair(&self) -> bool {
        self.from.is_some() && self.to.is_some() && !self.stays()
    }

    pub fn comes(&self) -> bool {
        self.to.is_some() && !self.stays()
    }

    pub fn goes(&self) -> bool {
        self.from.is_some() && !self.stays()
    }

    /// Something has to keep it in step while programs write.
    pub fn is_followed(&self) -> bool {
        self.misfit.is_some()
            || (self.comes() && self.up.is_some())
            || (self.goes() && self.down.is_some())
    }
}

/// A table that is in both forms.
#[derive(Clone, Debug)]
pub struct Moved {
    pub from: Name,
    pub to: Name,
    pub links: Vec<Link>,
}

impl Moved {
    /// How the columns of the form to come are called for now.
    pub fn beside(&self) -> HashMap<&str, &str> {
        let links = self.links.iter().filter(|l| l.to.is_some());
        links
            .map(|l| (l.to.as_deref().unwrap_or_default(), l.beside.as_str()))
            .collect()
    }

    pub fn link_from(&self, column: &str) -> Option<&Link> {
        self.links
            .iter()
            .find(|l| l.from.as_deref() == Some(column))
    }

    pub fn link_to(&self, column: &str) -> Option<&Link> {
        self.links.iter().find(|l| l.to.as_deref() == Some(column))
    }
}

/// The way from one form of a database to another one.
#[derive(Clone, Debug)]
pub struct Move {
    pub from: Schema,
    pub to: Schema,
    /// It undoes the step.
    pub back: bool,
    pub tables: Vec<Moved>,
    /// Names of tables that are only in the form to come, and only in the other one.
    pub fresh: Vec<Name>,
    pub gone: Vec<Name>,
    /// Lists of words that cannot simply grow. The new one has another name for now.
    pub words: Vec<Name>,
    /// SQL of a person: before the new rules are there, and after them.
    pub run: Option<String>,
    pub after: Option<String>,
    /// For the way back, before anything else of it.
    pub undo: Option<String>,
    /// An archive may know the values of columns that come, so none gets its first value
    /// for all rows at once.
    pub remembers: bool,
}

/// Whether all words of `old` are in `new`, in the same order.
pub fn grows(old: &Enum, new: &Enum) -> bool {
    let mut rest = new.values.iter();
    old.values.iter().all(|w| rest.any(|n| n == w))
}

/// `sql` with other names for columns. A name before a bracket or behind a dot of
/// another table is not one of them.
pub fn renamed(sql: &str, names: &HashMap<&str, &str>) -> String {
    if names.iter().all(|(a, b)| a == b) {
        return sql.into();
    }
    let list = text::tokens(sql);
    let mut out = String::new();
    for (i, token) in list.iter().enumerate() {
        let next = list[i + 1..].iter().find(|t| t.kind != Kind::Space);
        let called = next.is_some_and(|t| t.text == "(" || t.text == ".");
        let typed = i > 0 && list[i - 1].text == "::";
        let new = token.name().filter(|_| !called && !typed);
        match new.as_deref().and_then(|n| names.get(n)) {
            Some(new) => out += &quote(new),
            None => out += token.text,
        }
    }
    out
}

/// Whether an expression has one of these names in it.
pub fn mentions<'a>(sql: &str, mut names: impl Iterator<Item = &'a str>) -> bool {
    let all: HashSet<String> = text::names(sql).into_iter().collect();
    names.any(|n| all.contains(n))
}

/// What a step says about a column, without the questions.
struct Said<'a>(Vec<&'a What>);

impl<'a> Said<'a> {
    fn about(step: &'a Step, table: &Name, column: &str) -> Self {
        let tables = step.tables.iter().filter(|t| t.name == *table);
        let lines = tables.flat_map(|t| &t.lines);
        let of = lines.filter(|l: &&Answer| l.column.as_deref() == Some(column));
        Self(of.map(|l| &l.what).collect())
    }

    fn up(&self) -> Option<How> {
        self.0.iter().find_map(|w| match w {
            What::Up(sql) => Some(How::By(sql.clone())),
            _ => None,
        })
    }

    fn down(&self) -> Option<How> {
        self.0.iter().find_map(|w| match w {
            What::Down(sql) => Some(How::By(sql.clone())),
            _ => None,
        })
    }

    fn from(&self) -> Option<&'a str> {
        self.0.iter().find_map(|w| match w {
            What::FromColumn(name) => Some(name.as_str()),
            _ => None,
        })
    }

    fn old_rows(&self) -> Option<String> {
        self.0.iter().find_map(|w| match w {
            What::OldRows(sql) => Some(sql.clone()),
            _ => None,
        })
    }

    fn in_run(&self) -> bool {
        self.0.iter().any(|w| matches!(w, What::InRun))
    }
}

/// A column before and after the step, whichever way the move goes.
struct Pair<'a> {
    old: Option<&'a Column>,
    new: Option<&'a Column>,
    up: Option<How>,
    down: Option<How>,
    old_rows: Option<String>,
    in_run: bool,
}

fn section(step: &Step, kind: &str) -> Option<String> {
    let found = step.sections.iter().find(|s| s.kind == kind);
    found
        .map(|s| s.sql.clone())
        .filter(|sql| !text::solid(sql).is_empty())
}

impl Move {
    /// The step from `old` to `new`, or its way back.
    pub fn new(
        old: &Schema,
        new: &Schema,
        step: &Step,
        back: bool,
        can: &dyn Abilities,
    ) -> Result<Self> {
        let (from, to) = if back { (new, old) } else { (old, new) };
        let mut words: Vec<Name> = Vec::new();
        for e in &to.enums {
            if from.find_enum(&e.name).is_some_and(|was| !grows(was, e)) {
                words.push(e.name.clone());
            }
        }
        let mut tables = Vec::new();
        let (mut fresh, mut taken) = (Vec::new(), HashSet::new());
        for t in &new.tables {
            let lines = step.tables.iter().filter(|s| s.name == t.name);
            let source = lines.flat_map(|s| &s.lines).find_map(|l| match &l.what {
                What::FromTable(name) => Some(name),
                _ => None,
            });
            let before = match source {
                Some(name) => match old.table(name) {
                    Some(before) => Some(before),
                    None => bail!(
                        Conflict,
                        "there is no table {name} that could be {}",
                        t.name
                    ),
                },
                None => old.table(&t.name),
            };
            let Some(before) = before else {
                fresh.push(t.name.clone());
                continue;
            };
            // Programs of both forms would mean another table by it.
            if before.name != t.name && new.table(&before.name).is_some() {
                let e = err!(
                    Incompatible,
                    "{} becomes {}, and another table gets its name",
                    before.name,
                    t.name
                );
                return Err(e.with_hint("make two steps of it: first the new name, then the table that takes the old one"));
            }
            taken.insert(before.name.clone());
            let pairs = pairs(before, t, step)?;
            let (a, b) = if back { (t, before) } else { (before, t) };
            tables.push(Moved {
                from: a.name.clone(),
                to: b.name.clone(),
                links: links(pairs, (from, a), (to, b), back, &words, can),
            });
        }
        let gone = old.tables.iter().filter(|t| !taken.contains(&t.name));
        let gone: Vec<Name> = gone.map(|t| t.name.clone()).collect();
        let (fresh, gone) = if back { (gone, fresh) } else { (fresh, gone) };
        for m in &tables {
            unchangeable(from, to, m)?;
        }
        let forward = |kind| section(step, kind).filter(|_| !back);
        Ok(Self {
            from: from.clone(),
            to: to.clone(),
            back,
            tables,
            fresh,
            gone,
            words,
            run: forward("run"),
            after: forward("run after"),
            undo: section(step, "undo").filter(|_| back),
            remembers: false,
        })
    }

    pub fn moved_to(&self, table: &Name) -> Option<&Moved> {
        self.tables.iter().find(|m| m.to == *table)
    }

    /// The type of a column as long as both forms are there.
    pub fn type_beside(&self, ty: &Type) -> Type {
        type_with(ty, &|name| self.words.contains(name))
    }
}

/// `ty`, with the name for now where it is one of some lists of words.
fn type_with(ty: &Type, changed: &dyn Fn(&Name) -> bool) -> Type {
    match ty {
        Type::List(of) => Type::List(Box::new(type_with(of, changed))),
        Type::Named { name, args } if changed(name) => Type::Named {
            name: Name::new(&name.schema, aside(&name.name)),
            args: args.clone(),
        },
        other => other.clone(),
    }
}

/// What nobody can change while the table is in use.
fn unchangeable(from: &Schema, to: &Schema, m: &Moved) -> Result<()> {
    let (Some(a), Some(b)) = (from.table(&m.from), to.table(&m.to)) else {
        return Ok(());
    };
    let what = if a.partition_by != b.partition_by || a.partition_of != b.partition_of {
        "how the table is divided into parts"
    } else if a.inherits != b.inherits {
        "which table it inherits from"
    } else {
        return Ok(());
    };
    bail!(
        Incompatible,
        "{}: {what} has changed, and drain cannot do that in a table that is in use",
        m.to
    )
}

/// The columns of a table before and after the step.
fn pairs<'a>(old: &'a Table, new: &'a Table, step: &Step) -> Result<Vec<Pair<'a>>> {
    let mut pairs = Vec::new();
    let mut taken = HashSet::new();
    for c in &new.columns {
        let said = Said::about(step, &new.name, &c.name);
        let before = match said.from() {
            Some(name) => match old.column(name) {
                Some(before) => Some(before),
                None => bail!(
                    Conflict,
                    "{} had no column {name} that could be {}",
                    new.name,
                    c.name
                ),
            },
            None => old.column(&c.name),
        };
        if let Some(before) = before {
            taken.insert(before.name.as_str());
        }
        pairs.push(Pair {
            old: before,
            new: Some(c),
            up: said.up(),
            down: said.down(),
            old_rows: said.old_rows(),
            in_run: said.in_run(),
        });
    }
    for c in old.columns.iter().filter(|c| !taken.contains(&*c.name)) {
        let said = Said::about(step, &new.name, &c.name);
        pairs.push(Pair {
            old: Some(c),
            new: None,
            up: None,
            down: said.down(),
            old_rows: None,
            in_run: false,
        });
    }
    Ok(pairs)
}

fn links(
    pairs: Vec<Pair>,
    (x, a): (&Schema, &Table),
    (y, b): (&Schema, &Table),
    back: bool,
    words: &[Name],
    can: &dyn Abilities,
) -> Vec<Link> {
    let mut out: Vec<Link> = Vec::new();
    // A name that the form before has too is taken, unless it is the same column.
    let free = |name: &str| match a.column(name) {
        Some(_) => aside(name),
        None => name.to_string(),
    };
    for p in pairs {
        let (from, to) = if back { (p.new, p.old) } else { (p.old, p.new) };
        let (up, down) = match back {
            true => (p.down.clone(), p.up.clone()),
            false => (p.up.clone(), p.down.clone()),
        };
        let (old_rows, in_run) = match back {
            true => (None, false),
            false => (p.old_rows, p.in_run),
        };
        let (Some(from), Some(to)) = (from, to) else {
            let name = to.map(|c| c.name.clone());
            out.push(Link {
                from: from.map(|c| c.name.clone()),
                beside: name.as_deref().map(free).unwrap_or_default(),
                to: name,
                up,
                down,
                old_rows,
                in_run,
                ..Link::default()
            });
            continue;
        };
        let formula = |c: &Column| c.computed.as_ref().map(|x| text::expression(&x.expression));
        let changed = type_with(&to.ty, &|name| words.contains(name)) != from.ty
            && !(from.ty != to.ty && up.is_none() && can.widens(&from.ty, &to.ty));
        let one = from.name == to.name && !changed && formula(from) == formula(to);
        if !one && (from.computed.is_some() || to.computed.is_some()) {
            // The database computes one of them, so there is nothing to keep in step.
            out.push(Link {
                from: Some(from.name.clone()),
                down: down.filter(|_| from.computed.is_none()),
                ..Link::default()
            });
            out.push(Link {
                beside: free(&to.name),
                to: Some(to.name.clone()),
                up: up.filter(|_| to.computed.is_none()),
                ..Link::default()
            });
            continue;
        }
        let lost = |x: &Schema, a: &Table, from: &Column, y: &Schema, b: &Table, to: &Column| {
            let (Some(mut was), Some(now)) = (words_of(x, a, from), words_of(y, b, to)) else {
                return Vec::new();
            };
            was.retain(|w| !now.contains(w));
            was
        };
        let misfit = Misfit {
            nothing: from.nullable && !to.nullable,
            words: lost(x, a, from, y, b, to),
        };
        let mends = misfit.nothing || !misfit.words.is_empty();
        let mut link = Link {
            from: Some(from.name.clone()),
            to: Some(to.name.clone()),
            beside: from.name.clone(),
            in_run,
            old_rows,
            ..Link::default()
        };
        if one {
            match (&p.up, back) {
                (None, _) => {}
                (Some(_), false) if mends => {
                    link.up = up;
                    link.misfit = Some(misfit);
                }
                (Some(How::By(sql)), true) => {
                    // On the way forward, some rows have got a value instead of theirs.
                    let was = Misfit {
                        nothing: to.nullable && !from.nullable,
                        words: lost(y, b, to, x, a, from),
                    };
                    if was.nothing || !was.words.is_empty() {
                        link.mended = Some((was, sql.clone()));
                    } else {
                        // Without another way back, a value of another type is the same one.
                        let plain = from.ty != to.ty;
                        link.beside = aside(&to.name);
                        link.up = up.or_else(|| plain.then_some(How::Same));
                        link.down = down;
                    }
                }
                _ => {
                    // All values change, and one column cannot mean two things.
                    link.beside = aside(&to.name);
                    link.up = up;
                    link.down = down;
                }
            }
            out.push(link);
            continue;
        }
        link.beside = match from.name == to.name {
            true => aside(&to.name),
            false => free(&to.name),
        };
        // Words that are not there any more are an answer for these rows only.
        let only_lost = !misfit.words.is_empty()
            && from.ty.element() == to.ty.element()
            && up.as_ref().is_some_and(|how| match how {
                How::By(sql) => !mentions(sql, std::iter::once(from.name.as_str())),
                How::Same => false,
            });
        link.misfit = only_lost.then_some(misfit);
        link.up = Some(up.unwrap_or(How::Same));
        link.down = Some(down.unwrap_or(How::Same));
        out.push(link);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Plain;

    impl Abilities for Plain {
        fn widens(&self, from: &Type, to: &Type) -> bool {
            matches!((from, to), (Type::VarChar(_), Type::Text))
        }

        fn at_once(&self, _: &str) -> bool {
            false
        }
    }

    fn of(old: &str, new: &str, step: &str, back: bool) -> Move {
        let (old, new) = (Schema::parse(old).unwrap(), Schema::parse(new).unwrap());
        let text = format!(
            "step x\nfrom {}\nto {}\n\n{step}",
            crate::schema::steps::mark(&old.fingerprint()),
            crate::schema::steps::mark(&new.fingerprint())
        );
        let scope = crate::schema::drn::Scope::default();
        let step = Step::parse("x.drn", &text, &scope).unwrap();
        Move::new(&old, &new, &step, back, &Plain).unwrap()
    }

    const OLD: &str =
        "drn 2\n\nbooks\n  id: int key\n  name: str\n  price: str\n  size: str(5)\n  plan: str?\n";
    const NEW: &str = "drn 2\n\nbooks\n  id: int key\n  title: str\n  price: decimal\n  size: str\n  plan: str\n  kind: str = \"new\"\n";
    const STEP: &str = "table books\n  title: from name\n  price: up price::numeric\n  plan: up 'free'\n  name: down title\n";

    #[test]
    fn a_name_for_another_table() {
        let old = Schema::parse("drn 2\n\nnotes\n  id: int key\n").unwrap();
        let new = "drn 2\n\nnotes\n  id: int key\n  pinned: bool\n\nold_notes\n  id: int key\n";
        let new = Schema::parse(new).unwrap();
        let text = format!(
            "step x\nfrom {}\nto {}\n\ntable old_notes\n  from notes\n",
            crate::schema::steps::mark(&old.fingerprint()),
            crate::schema::steps::mark(&new.fingerprint())
        );
        let step = Step::parse("x.drn", &text, &crate::schema::drn::Scope::default()).unwrap();
        for back in [false, true] {
            let e = Move::new(&old, &new, &step, back, &Plain).unwrap_err();
            assert!(e.to_string().contains("another table gets its name"), "{e}");
        }
    }

    #[test]
    fn columns_forward() {
        let m = of(OLD, NEW, STEP, false);
        let t = &m.tables[0];
        let title = t.link_to("title").unwrap();
        assert!(title.is_pair() && title.beside == "title" && title.up == Some(How::Same));
        let price = t.link_to("price").unwrap();
        assert!(price.is_pair() && price.beside == "drain_price");
        assert_eq!(price.down, Some(How::Same));
        // The type grows in its place.
        assert!(t.link_to("size").unwrap().stays());
        let plan = t.link_to("plan").unwrap();
        assert!(plan.stays() && plan.misfit.as_ref().unwrap().nothing);
        let kind = t.link_to("kind").unwrap();
        assert!(kind.comes() && !kind.is_followed());
    }

    #[test]
    fn columns_back() {
        let m = of(OLD, NEW, STEP, true);
        let t = &m.tables[0];
        let name = t.link_to("name").unwrap();
        assert!(name.is_pair() && name.from.as_deref() == Some("title"));
        let size = t.link_to("size").unwrap();
        assert!(size.is_pair() && size.beside == "drain_size");
        let plan = t.link_to("plan").unwrap();
        assert!(plan.stays() && plan.mended.is_some());
        assert!(t.link_from("kind").unwrap().goes());
    }

    #[test]
    fn names_in_expressions() {
        let names = HashMap::from([("price", "drain_price"), ("x", "x")]);
        let sql = "price > 0 AND price(x) <> 'price' AND (a.price)::price";
        assert_eq!(
            renamed(sql, &names),
            "drain_price > 0 AND price(x) <> 'price' AND (a.drain_price)::price"
        );
        assert!(aside(&"x".repeat(70)).len() <= LONGEST);
    }
}
