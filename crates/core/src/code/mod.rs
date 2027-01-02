//! Code for ORMs and other clients, made of a schema.
//!
//! Each target first makes a copy of the schema that has only what it has words for,
//! and then writes that copy. So what is lost is known without a list of warnings that
//! could forget something: it is what differs between both. It also is what a database
//! has that is made from the code, which `ci/live/generate.sh` compares.

mod drizzle;
mod gorm;
pub(crate) mod jobs;
mod names;
mod prisma;
mod sqlalchemy;
mod sqlx;

use crate::error::{Error, Result, err};
use crate::schema::sql::type_sql;
use crate::schema::*;
use names::Taken;
use std::collections::HashMap;
use std::str::FromStr;

/// What code can be made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Orm {
    /// Drizzle, for TypeScript.
    Drizzle,
    /// The `schema.prisma` of Prisma Client 7.
    Prisma,
    /// SQLAlchemy 2, for Python.
    SqlAlchemy,
    /// GORM, for Go.
    Gorm,
    /// sqlx, for Rust: types of the rows, and functions with plain SQL.
    Sqlx,
}

impl Orm {
    pub const ALL: [Self; 5] = [
        Self::Drizzle,
        Self::Prisma,
        Self::SqlAlchemy,
        Self::Gorm,
        Self::Sqlx,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Drizzle => "drizzle",
            Self::Prisma => "prisma",
            Self::SqlAlchemy => "sqlalchemy",
            Self::Gorm => "gorm",
            Self::Sqlx => "sqlx",
        }
    }

    /// What begins a comment.
    fn comment(self) -> &'static str {
        match self {
            Self::SqlAlchemy => "#",
            _ => "//",
        }
    }
}

impl std::fmt::Display for Orm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Orm {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self> {
        let found = Self::ALL.into_iter().find(|orm| orm.as_str() == name);
        found.ok_or_else(|| {
            let all = Self::ALL.map(Self::as_str).join(", ");
            err!(Usage, "drain has no generator {name}, only {all}")
        })
    }
}

/// Something that the code does not say, or not as the database has it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limit {
    /// The same words as in [`Change`].
    pub kind: String,
    /// The table it belongs to, if it is not the table itself.
    pub table: Option<String>,
    pub name: String,
    /// What is different, for people.
    pub message: String,
}

/// What [`Schema::to_code`] makes.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Code {
    pub orm: Orm,
    pub text: String,
    /// A second file that belongs to the user as soon as it is written: functions that
    /// get, insert, update and delete one row. Only sqlx has it.
    ///
    /// It uses the first file as the module `schema` beside it.
    pub queries: Option<String>,
    /// What the code says: what a database has that the ORM makes from it.
    pub schema: Schema,
    pub limits: Vec<Limit>,
}

impl Schema {
    /// Code for a client. The same schema always gives the same code.
    pub fn to_code(&self, orm: Orm) -> Code {
        let mut whole = self.clone();
        whole.sort();
        let mut notes = Vec::new();
        let flat = flatten(&whole, &mut notes);
        let (fitted, text, queries) = match orm {
            Orm::Drizzle => {
                let fitted = drizzle::fit(flat.clone(), &mut notes);
                let text = drizzle::print(&fitted, &flat);
                (fitted, text, None)
            }
            Orm::Prisma => {
                let fitted = prisma::fit(flat.clone(), &mut notes);
                let text = prisma::print(&fitted, &flat);
                (fitted, text, None)
            }
            Orm::SqlAlchemy => {
                let fitted = sqlalchemy::fit(flat.clone());
                let text = sqlalchemy::print(&fitted, &flat);
                (fitted, text, None)
            }
            Orm::Gorm => {
                let fitted = gorm::fit(flat.clone());
                let text = gorm::print(&fitted, &flat);
                (fitted, text, None)
            }
            Orm::Sqlx => {
                let text = sqlx::rows(&flat, &mut notes);
                (flat.clone(), text, Some(sqlx::queries(&flat)))
            }
        };
        let mut limits = Vec::new();
        // Plain SQL can use everything, whether or not the types say it.
        if orm != Orm::Sqlx {
            limits.extend(whole.changes(&fitted).into_iter().map(Limit::from));
            one_line_for_uniques(&mut limits);
        }
        for note in notes {
            let same = |l: &&mut Limit| {
                (&l.kind, &l.table, &l.name) == (&note.kind, &note.table, &note.name)
            };
            match limits.iter_mut().find(same) {
                Some(l) if l.message == GONE => *l = note,
                Some(l) => l.message = format!("{}; it {}", l.message, note.message),
                None => limits.push(note),
            }
        }
        let header = format!(
            "{} Generated by drain from the schema of a database. Do not edit: run drain generate again.\n",
            orm.comment()
        );
        Code {
            orm,
            text: header + &text,
            queries,
            schema: fitted,
            limits,
        }
    }
}

impl From<Change> for Limit {
    fn from(change: Change) -> Self {
        let message = match (&change.before, &change.after) {
            (Some(_), None) => GONE.into(),
            (None, _) => MADE.into(),
            (Some(before), Some(after)) => difference(before, after),
        };
        Self {
            kind: change.kind,
            table: change.table,
            name: change.name,
            message,
        }
    }
}

/// In one line, what becomes of something.
fn difference(before: &str, after: &str) -> String {
    let notes = |text: &str| -> (Vec<String>, String) {
        let (notes, rest): (Vec<&str>, Vec<&str>) = text
            .lines()
            .partition(|l| l.trim_start().starts_with("note: "));
        let rest: Vec<&str> = rest.iter().map(|l| l.trim()).collect();
        (
            notes.iter().map(|l| l.to_string()).collect(),
            rest.join("; "),
        )
    };
    let ((noted, before), (kept, after)) = (notes(before), notes(after));
    match before == after {
        true if noted != kept => COMMENT.into(),
        // A table has lines, of which some are not there any more.
        _ if before.starts_with(&format!("{after}; ")) => {
            format!(
                "is in the code without this: {}",
                &before[after.len() + 2..]
            )
        }
        _ => format!("is {after} in the code, not {before}"),
    }
}

const GONE: &str = "is not in the code";
const MADE: &str = "is only made by the code";

/// A constraint that became an index of the same name is one change, not two.
fn one_line_for_uniques(limits: &mut Vec<Limit>) {
    let all = limits.clone();
    let other = |l: &Limit, kind: &str, message: &str| {
        let same = |o: &&Limit| (&o.table, &o.name) == (&l.table, &l.name);
        let mut others = all.iter().filter(same);
        others.any(|o| o.kind == kind && o.message == message)
    };
    limits.retain(|l| !(l.kind == "index" && l.message == MADE && other(l, "unique", GONE)));
    for l in limits.iter_mut() {
        if l.kind == "unique" && l.message == GONE && other(l, "index", MADE) {
            l.message = "is a unique index in the code, and no constraint".into();
        }
    }
}

/// Most comments are lost everywhere, so they are not worth a line each.
const COMMENT: &str = "has a comment that is only a comment in the code";

/// What no target has: partitions are part of their table, and the columns of a table
/// that others inherit from are also in those.
fn flatten(schema: &Schema, notes: &mut Vec<Limit>) -> Schema {
    let mut flat = schema.clone();
    flat.tables.retain(|t| {
        if let Some((of, _)) = &t.partition_of {
            notes.push(Limit {
                kind: "table".into(),
                table: None,
                name: t.name.to_string(),
                message: format!("is a partition of {of}, which is in the code"),
            });
        }
        t.partition_of.is_none()
    });
    for table in &mut flat.tables {
        let mut columns: Vec<Column> = Vec::new();
        inherited(schema, &table.inherits, &mut columns);
        for own in std::mem::take(&mut table.columns) {
            match columns.iter_mut().find(|c| c.name == own.name) {
                Some(column) => *column = own,
                None => columns.push(own),
            }
        }
        // What a domain says counts for each of its columns.
        for column in &mut columns {
            if let Type::Named { name, .. } = &column.ty
                && let Some(domain) = schema.find_domain(name)
            {
                column.nullable &= domain.nullable;
                if column.default.is_none() {
                    column.default.clone_from(&domain.default);
                }
            }
        }
        table.columns = columns;
        table.inherits.clear();
    }
    flat.extensions.clear();
    flat.views.clear();
    flat.functions.clear();
    flat.triggers.clear();
    flat.other.clear();
    flat
}

fn inherited(schema: &Schema, parents: &[Name], columns: &mut Vec<Column>) {
    for parent in parents.iter().filter_map(|name| schema.table(name)) {
        inherited(schema, &parent.inherits, columns);
        for column in &parent.columns {
            if !columns.iter().any(|c| c.name == column.name) {
                columns.push(Column {
                    auto: None,
                    ..column.clone()
                });
            }
        }
    }
}

/// Without comments on anything but, if `columns`, columns.
fn forget_comments(schema: &mut Schema, columns: bool) {
    schema.schemas.iter_mut().for_each(|s| s.comment = None);
    schema.enums.iter_mut().for_each(|e| e.comment = None);
    schema.sequences.iter_mut().for_each(|s| s.comment = None);
    for table in &mut schema.tables {
        table.comment = None;
        if !columns {
            table.columns.iter_mut().for_each(|c| c.comment = None);
        }
        let keys = table.primary_key.iter_mut().chain(&mut table.uniques);
        keys.for_each(|k| k.comment = None);
        table.checks.iter_mut().for_each(|c| c.comment = None);
        table.foreign_keys.iter_mut().for_each(|k| k.comment = None);
        table.indexes.iter_mut().for_each(|i| i.comment = None);
    }
}

/// What tables have beside their columns and constraints.
fn forget_storage(table: &mut Table) {
    table.unlogged = false;
    table.options.clear();
    table.partition_by = None;
    table.constraints.clear();
}

/// A unique constraint where there are only unique indexes.
fn as_index(key: Key) -> Index {
    let part = |name| IndexPart {
        of: IndexOf::Column(name),
        collation: None,
        class: None,
        descending: false,
        nulls_first: None,
    };
    Index {
        name: key.name,
        unique: true,
        nulls_equal: key.nulls_equal,
        method: "btree".into(),
        parts: key.columns.into_iter().map(part).collect(),
        include: key.include,
        options: Vec::new(),
        predicate: None,
        comment: key.comment,
    }
}

impl Schema {
    /// A domain is what it is made of; everything else is itself.
    fn base<'a>(&'a self, ty: &'a Type) -> &'a Type {
        match ty {
            Type::Named { name, .. } => match self.find_domain(name) {
                Some(domain) => self.base(&domain.ty),
                None => ty,
            },
            _ => ty,
        }
    }

    /// The columns of domains as columns of what those are made of.
    fn unfold(&self, table: &mut Table) {
        for column in &mut table.columns {
            let before = column.ty.clone();
            self.unfold_column(column);
            if column.ty == before || column.ty.is_list() {
                continue;
            }
            // PostgreSQL says so wherever it uses such a column as its base.
            let name = text::quote(&column.name);
            let cast = format!("{name}::{}", type_sql(&column.ty));
            let plain = |sql: &mut String| *sql = replace_word(sql, &cast, &name);
            table
                .checks
                .iter_mut()
                .for_each(|c| plain(&mut c.expression));
            for index in &mut table.indexes {
                index.predicate.iter_mut().for_each(plain);
                for part in &mut index.parts {
                    if let IndexOf::Expression(sql) = &mut part.of {
                        plain(sql);
                    }
                }
            }
        }
    }

    fn unfold_column(&self, column: &mut Column) {
        column.ty = match &column.ty {
            Type::List(of) => Type::List(Box::new(self.base(of).clone())),
            ty => self.base(ty).clone(),
        };
        let default = column.default.take();
        column.default = default.and_then(|value| text::settled(value, &column.ty));
    }

    fn enum_of(&self, ty: &Type) -> Option<&Enum> {
        match ty {
            Type::Named { name, .. } => self.find_enum(name),
            _ => None,
        }
    }
}

/// Replaces `word` where it does not continue another one.
fn replace_word(text: &str, word: &str, with: &str) -> String {
    let inside = |c: char| text::is_word(c) || c == '.' || c == '"';
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(word) {
        let (before, after) = (&rest[..at], &rest[at + word.len()..]);
        let begins = !before.ends_with(inside);
        let ends = !after.starts_with(|c: char| text::is_word(c) || c == '(' || c == '[');
        out += before;
        out += if begins && ends { with } else { word };
        rest = after;
    }
    out + rest
}

/// The name of something in the code, for everything that stands on its own there.
struct Types(HashMap<Name, String>);

impl Types {
    /// Tables are called as one of their rows. Those of other schemas have that in their
    /// name only if it is taken.
    fn new(schema: &Schema, style: fn(&str) -> String, taken: &mut Taken) -> Self {
        let tables = schema
            .tables
            .iter()
            .map(|t| (&t.name, names::singular(&t.name.name)));
        let enums = schema.enums.iter().map(|e| (&e.name, e.name.name.clone()));
        Self::of(tables.chain(enums), style, taken)
    }

    fn of<'a>(
        all: impl Iterator<Item = (&'a Name, String)>,
        style: fn(&str) -> String,
        taken: &mut Taken,
    ) -> Self {
        let mut map = HashMap::new();
        for (name, word) in all {
            let long = style(&format!("{}_{word}", name.schema));
            map.insert(name.clone(), taken.take([style(&word), long]));
        }
        Self(map)
    }

    fn get(&self, name: &Name) -> &str {
        self.0.get(name).map_or("", String::as_str)
    }
}

/// The names of the columns of a table in the code.
struct Fields(HashMap<String, String>);

impl Fields {
    fn new(table: &Table, style: fn(&str) -> String, taken: &mut Taken) -> Self {
        let columns = table.columns.iter().map(|c| {
            let name = style(&c.name);
            let other = format!("{name}_");
            (c.name.clone(), taken.take([name, other]))
        });
        Self(columns.collect())
    }

    fn get(&self, column: &str) -> &str {
        self.0.get(column).map_or("", String::as_str)
    }

    fn list(&self, columns: &[String], before: &str) -> String {
        let all = columns.iter().map(|c| format!("{before}{}", self.get(c)));
        all.collect::<Vec<_>>().join(", ")
    }
}

/// `{a,"b c"}`, a list as PostgreSQL writes it. `None` if it is not that simple.
fn list_items(text: &str) -> Option<Vec<String>> {
    let mut inner = text.strip_prefix('{')?.strip_suffix('}')?;
    let mut items = Vec::new();
    while !inner.is_empty() {
        let (item, rest) = match inner.strip_prefix('"') {
            Some(quoted) => {
                let (item, rest) = quoted.split_once('"')?;
                (item, rest)
            }
            None => {
                let end = inner.find(',').unwrap_or(inner.len());
                inner.split_at(end)
            }
        };
        let odd = item.contains(['\\', '{', '}']) || item.eq_ignore_ascii_case("null");
        if odd || !(rest.is_empty() || rest.starts_with(',')) {
            return None;
        }
        items.push(item.to_string());
        inner = rest.strip_prefix(',').unwrap_or_default();
    }
    Some(items)
}

/// A string in double quotes, with the escapes that TypeScript, Python, Go, Rust and
/// Prisma all know.
fn string(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out += "\\\"",
            '\\' => out += "\\\\",
            '\n' => out += "\\n",
            '\r' => out += "\\r",
            '\t' => out += "\\t",
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                out += &format!("\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The lines of a comment, for a language where one ends at any of these characters.
/// Otherwise, the rest would be code.
fn lines(text: &str) -> Vec<String> {
    let text = text.replace("\r\n", "\n");
    let ends = |c: char| c.is_control() && c != '\t' || matches!(c, '\u{2028}' | '\u{2029}');
    let text = text.strip_suffix('\n').unwrap_or(&text);
    text.split(ends).map(str::to_string).collect()
}

/// A comment of the database as one of the code, which ends with its line.
fn remark(out: &mut String, comment: &Option<String>, before: &str) {
    for line in comment.iter().flat_map(|c| lines(c)) {
        *out += format!("{before} {line}").trim_end();
        out.push('\n');
    }
}

#[cfg(test)]
mod tests;
