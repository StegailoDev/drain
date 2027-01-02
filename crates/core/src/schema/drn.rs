//! The text of `schema.drn`. Nobody else knows how it looks: [`print`] makes it of a
//! model, [`parse`] makes a model of it, and [`snippet`] shows a single thing.
//!
//! The first line, `drn 1`, is the version of the format. A file without it is of
//! version 1, and every later format has to have it.

use super::model::*;
use super::text::{self, is_word};
use crate::error::{Error, Result, err};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

const VERSION: u32 = 1;

/// Lines in a table that are no columns. Columns with such a name are in quotes. Some
/// have no meaning yet.
const IN_TABLE: &[&str] = &[
    "check",
    "constraint",
    "down",
    "drop",
    "foreign",
    "index",
    "inherits",
    "key",
    "note",
    "options",
    "partition",
    "unique",
    "unlogged",
    "up",
    "was",
];
/// What begins a line on the left, unless it stands alone there.
const ON_TOP: &[&str] = &[
    "domain",
    "drn",
    "enum",
    "extension",
    "function",
    "materialized",
    "migration",
    "procedure",
    "schema",
    "sequence",
    "sql",
    "trigger",
    "view",
];
/// What may follow the kind of a constraint or index in place of its name.
const BEFORE_COLON: &[&str] = &[
    "deferrable",
    "deferred",
    "index",
    "no",
    "not",
    "nulls",
    "using",
    "with",
];
const VALUES: &[&str] = &["false", "now", "null", "random", "sql", "true"];

/// Short names of types, and their names in the catalog.
const TYPES: &[(&str, &str)] = &[
    ("bool", "bool"),
    ("smallint", "int2"),
    ("int", "int4"),
    ("bigint", "int8"),
    ("real", "float4"),
    ("float", "float8"),
    ("decimal", "numeric"),
    ("str", "text"),
    ("bytes", "bytea"),
    ("uuid", "uuid"),
    ("json", "jsonb"),
    ("date", "date"),
    ("time", "timestamptz"),
];

// ---------------------------------------------------------------------------- print

/// One thing of a schema.
pub enum Item<'a> {
    Namespace(&'a Namespace),
    Extension(&'a Extension),
    Enum(&'a Enum),
    Domain(&'a Domain),
    Sequence(&'a Sequence),
    /// Only what belongs to none of its parts.
    Table(&'a Table),
    WholeTable(&'a Table),
    Column(&'a Table, &'a Column),
    PrimaryKey(&'a Table, &'a Key),
    Unique(&'a Table, &'a Key),
    Check(&'a Table, &'a Check),
    ForeignKey(&'a Table, &'a ForeignKey),
    Index(&'a Table, &'a Index),
    Constraint(&'a Constraint),
    View(&'a View),
    Function(&'a Function),
    Trigger(&'a Trigger),
    Other(&'a Other),
}

/// The text of a whole schema.
pub fn print(schema: &Schema) -> String {
    let mut p = Printer::new(schema);
    p.line(0, &format!("drn {VERSION}"));
    fn group<'a>(p: &mut Printer<'a>, items: Vec<Item<'a>>, apart: bool) {
        for (i, item) in items.iter().enumerate() {
            if i == 0 || apart {
                p.out.push('\n');
            }
            p.item(0, item);
        }
    }
    let s = schema;
    group(
        &mut p,
        s.extensions.iter().map(Item::Extension).collect(),
        false,
    );
    group(
        &mut p,
        s.schemas.iter().map(Item::Namespace).collect(),
        false,
    );
    let enums = s.enums.iter().filter(|e| !p.inline.contains(&e.name));
    let enums = enums.map(Item::Enum).collect();
    group(&mut p, enums, false);
    group(&mut p, s.domains.iter().map(Item::Domain).collect(), false);
    group(
        &mut p,
        s.sequences.iter().map(Item::Sequence).collect(),
        false,
    );
    for table in &s.tables {
        p.out.push('\n');
        p.table(table);
    }
    group(&mut p, s.views.iter().map(Item::View).collect(), true);
    group(
        &mut p,
        s.functions.iter().map(Item::Function).collect(),
        true,
    );
    group(&mut p, s.triggers.iter().map(Item::Trigger).collect(), true);
    group(&mut p, s.other.iter().map(Item::Other).collect(), true);
    p.out
}

/// The lines for a single thing, as they could be in a file.
pub fn snippet<'a>(schema: &'a Schema, item: &Item<'a>) -> String {
    let mut p = Printer::new(schema);
    p.item(0, item);
    p.out.trim_end().to_string()
}

struct Printer<'a> {
    schema: &'a Schema,
    /// Enums that are written in the column they are called after.
    inline: HashSet<Name>,
    out: String,
}

fn quoted(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out += "\\n",
            '\r' => out += "\\r",
            '\t' => out += "\\t",
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A name as it is, or in quotes if it could be taken for something else.
fn word(name: &str, reserved: &[&str]) -> String {
    let plain = !name.is_empty()
        && name.chars().all(is_word)
        && !name.starts_with(|c: char| c.is_numeric())
        && !reserved.contains(&name);
    if plain { name.into() } else { quoted(name) }
}

fn named(name: &Name, reserved: &[&str]) -> String {
    match name.is_public() {
        true => word(&name.name, reserved),
        false => format!("{}.{}", word(&name.schema, reserved), word(&name.name, &[])),
    }
}

fn words(names: &[String]) -> String {
    let names = names.iter().map(|n| word(n, &[]));
    names.collect::<Vec<_>>().join(", ")
}

fn sequence_options(o: &SequenceOptions) -> String {
    let mut out = String::new();
    for (name, value) in [
        ("start", o.start),
        ("step", o.step),
        ("min", o.min),
        ("max", o.max),
        ("cache", o.cache),
    ] {
        if let Some(value) = value {
            let _ = write!(out, " {name} {value}");
        }
    }
    if o.cycle {
        out += " cycle";
    }
    out
}

fn timing(t: Timing) -> &'static str {
    match t {
        Timing::Immediate => "",
        Timing::Deferrable => " deferrable",
        Timing::Deferred => " deferred",
    }
}

/// What may stand behind a reference.
fn rules(k: &ForeignKey) -> String {
    let mut out = String::new();
    if k.on_delete != Action::NoAction {
        let _ = write!(out, " on delete {}", k.on_delete.as_str());
        if !k.on_delete_columns.is_empty() {
            let _ = write!(out, " ({})", words(&k.on_delete_columns));
        }
    }
    if k.on_update != Action::NoAction {
        let _ = write!(out, " on update {}", k.on_update.as_str());
    }
    if k.match_full {
        out += " match full";
    }
    out += timing(k.timing);
    if k.not_valid {
        out += " not valid";
    }
    out
}

/// The name that an enum has if it is written in its column.
fn enum_of(table: &Name, column: &str) -> Name {
    Name::new(&table.schema, format!("{}_{column}", table.name))
}

impl<'a> Printer<'a> {
    fn new(schema: &'a Schema) -> Self {
        let mut inline = HashSet::new();
        for table in &schema.tables {
            for column in &table.columns {
                let name = enum_of(&table.name, &column.name);
                let found = schema.find_enum(&name);
                if *column.ty.element() == Type::named(name.clone())
                    && found.is_some_and(|e| e.values.len() > 1 && e.comment.is_none())
                {
                    inline.insert(name);
                }
            }
        }
        Self {
            schema,
            inline,
            out: String::new(),
        }
    }

    fn line(&mut self, depth: usize, text: &str) {
        if !text.is_empty() {
            self.out.extend(std::iter::repeat_n("  ", depth));
            self.out += text;
        }
        self.out.push('\n');
    }

    fn note(&mut self, depth: usize, comment: &Option<String>) {
        let Some(comment) = comment else { return };
        let plain = comment.trim() == comment
            && !comment.is_empty()
            && !comment.starts_with('"')
            && !comment.contains(char::is_control);
        let text = if plain {
            comment.clone()
        } else {
            quoted(comment)
        };
        self.line(depth, &format!("note: {text}"));
    }

    fn block(&mut self, depth: usize, sql: &str) {
        for line in sql.trim_end().split('\n') {
            self.line(depth, line);
        }
    }

    fn ty(&self, ty: &Type) -> String {
        let brackets = |args: &Option<String>| match args {
            Some(args) => format!("({args})"),
            None => String::new(),
        };
        let pg = |name: &str, n: &Option<u32>| match n {
            Some(n) => format!("pg.{name}({n})"),
            None => format!("pg.{name}"),
        };
        match ty {
            Type::Bool => "bool".into(),
            Type::SmallInt => "smallint".into(),
            Type::Int => "int".into(),
            Type::BigInt => "bigint".into(),
            Type::Real => "real".into(),
            Type::Double => "float".into(),
            Type::Decimal(None) => "decimal".into(),
            Type::Decimal(Some((p, s))) => format!("decimal({p}, {s})"),
            Type::Text => "str".into(),
            Type::VarChar(Some(n)) => format!("str({n})"),
            Type::VarChar(None) => "pg.varchar".into(),
            Type::Char(n) => pg("char", n),
            Type::Bytes => "bytes".into(),
            Type::Uuid => "uuid".into(),
            Type::Json => "pg.json".into(),
            Type::Jsonb => "json".into(),
            Type::Date => "date".into(),
            Type::Timestamp {
                precision,
                zone: true,
            } => match precision {
                Some(n) => format!("time({n})"),
                None => "time".into(),
            },
            Type::Timestamp { precision, .. } => pg("timestamp", precision),
            Type::Time {
                precision,
                zone: true,
            } => pg("timetz", precision),
            Type::Time { precision, .. } => pg("time", precision),
            Type::Native { name, args } => {
                // `pg.char` is the other one.
                format!("pg.{}{}", word(name, &["char"]), brackets(args))
            }
            Type::Named { name, args } => match self.schema.find_enum(name) {
                Some(e) if self.inline.contains(name) => {
                    let values = e.values.iter().map(|v| word(v, &[]));
                    values.collect::<Vec<_>>().join(" | ")
                }
                _ => {
                    let mut reserved: Vec<&str> = TYPES.iter().map(|(name, _)| *name).collect();
                    reserved.push("pg");
                    named(name, &reserved) + &brackets(args)
                }
            },
            Type::List(of) => format!("[{}]", self.ty(of)),
        }
    }

    fn value(&self, value: &Value, ty: &Type) -> String {
        let an_enum = match ty {
            Type::Named { name, .. } => self.schema.find_enum(name).is_some(),
            _ => false,
        };
        match value {
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.clone(),
            Value::Text(t) if an_enum => word(t, VALUES),
            Value::Text(t) => quoted(t),
            Value::EmptyList => "[]".into(),
            Value::Now => "now".into(),
            Value::RandomUuid => "random".into(),
            Value::Sql(sql) => format!("sql {sql}"),
        }
    }

    /// The columns that a foreign key points to, unless they are the primary key.
    fn target(&self, k: &ForeignKey) -> String {
        let key = self
            .schema
            .table(&k.table)
            .and_then(|t| t.primary_key.as_ref());
        match key.is_some_and(|key| key.columns == k.target) {
            true => named(&k.table, &[]),
            false => format!("{}({})", named(&k.table, &[]), words(&k.target)),
        }
    }

    /// A foreign key that can stand in the line of its column, in place of the type.
    fn reference(&self, t: &'a Table, c: &Column) -> Option<&'a ForeignKey> {
        let fits = |k: &&ForeignKey| {
            let target = self.schema.table(&k.table);
            let to = target.and_then(|t| t.column(k.target.first()?));
            k.columns == [c.name.as_str()]
                && k.name == k.usual_name(&t.name.name)
                && k.comment.is_none()
                && to.is_some_and(|to| to.ty == c.ty)
                // Otherwise nobody knows what it is.
                && !(k.table == t.name && k.target == k.columns)
        };
        t.foreign_keys.iter().find(fits)
    }

    /// A key that can be said with one word behind its column.
    fn short(t: &Table, k: &Key, suffix: &str) -> bool {
        let usual = match suffix {
            "pkey" => default_name(&t.name.name, &[] as &[&str], suffix),
            _ => default_name(&t.name.name, &k.columns, suffix),
        };
        k.columns.len() == 1 && *k == Key::new(usual, k.columns.clone())
    }

    fn column(&mut self, depth: usize, t: &Table, c: &Column, alone: bool) {
        let mut out = format!("{}: ", word(&c.name, IN_TABLE));
        let reference = if alone { None } else { self.reference(t, c) };
        out += &match reference {
            Some(k) => format!("-> {}", self.target(k)),
            None => self.ty(&c.ty),
        };
        if c.nullable {
            out.push('?');
        }
        if !alone {
            let own = |k: &&Key| k.columns == [c.name.as_str()];
            if t.primary_key
                .iter()
                .any(|k| own(&k) && Self::short(t, k, "pkey"))
            {
                out += " key";
            }
            if t.uniques
                .iter()
                .any(|k| own(&k) && Self::short(t, k, "key"))
            {
                out += " unique";
            }
        }
        if let Some(k) = reference {
            out += &rules(k);
        }
        if let Some(collation) = &c.collation {
            let _ = write!(out, " collate {}", named(collation, &[]));
        }
        if let Some(a) = &c.auto {
            out += match a.kind {
                AutoKind::ByDefault => " auto",
                AutoKind::Always => " auto always",
                AutoKind::Serial => " auto serial",
            };
            out += &sequence_options(&a.options);
            let usual = default_name(&t.name.name, &[&c.name], "seq");
            if a.sequence != Name::new(&t.name.schema, usual) {
                let _ = write!(out, " name {}", named(&a.sequence, &[]));
            }
        }
        if let Some(value) = &c.default {
            let _ = write!(out, " = {}", self.value(value, &c.ty));
        }
        if let Some(computed) = &c.computed {
            let how = if computed.stored {
                "computed"
            } else {
                "virtual"
            };
            let _ = write!(out, " {how} {}", computed.expression);
        }
        self.line(depth, &out);
        self.note(depth + 1, &c.comment);
    }

    fn table(&mut self, t: &'a Table) {
        self.item(0, &Item::Table(t));
        for c in &t.columns {
            self.column(1, t, c, false);
        }
        if let Some(k) = &t.primary_key
            && (!Self::short(t, k, "pkey") || t.column(&k.columns[0]).is_none())
        {
            self.item(1, &Item::PrimaryKey(t, k));
        }
        for k in &t.uniques {
            if !Self::short(t, k, "key") || t.column(&k.columns[0]).is_none() {
                self.item(1, &Item::Unique(t, k));
            }
        }
        for c in &t.checks {
            self.item(1, &Item::Check(t, c));
        }
        for k in &t.foreign_keys {
            let inline = t.columns.iter().filter_map(|c| self.reference(t, c));
            if !inline.into_iter().any(|found| found == k) {
                self.item(1, &Item::ForeignKey(t, k));
            }
        }
        for c in &t.constraints {
            self.item(1, &Item::Constraint(c));
        }
        for i in &t.indexes {
            self.item(1, &Item::Index(t, i));
        }
    }

    fn key(&mut self, depth: usize, kind: &str, k: &Key, usual: &str) {
        let mut out = kind.to_string();
        if k.name != usual {
            let _ = write!(out, " {}", word(&k.name, BEFORE_COLON));
        }
        if k.nulls_equal {
            out += " nulls equal";
        }
        out += timing(k.timing);
        let _ = write!(out, ": {}", words(&k.columns));
        if !k.include.is_empty() {
            let _ = write!(out, " include {}", words(&k.include));
        }
        self.line(depth, &out);
        self.note(depth + 1, &k.comment);
    }

    fn check(&mut self, depth: usize, c: &Check, usual: &str) {
        let mut out = String::from("check");
        if c.name != usual {
            let _ = write!(out, " {}", word(&c.name, BEFORE_COLON));
        }
        if c.no_inherit {
            out += " no inherit";
        }
        if c.not_valid {
            out += " not valid";
        }
        self.line(depth, &format!("{out}: {}", c.expression));
        self.note(depth + 1, &c.comment);
    }

    fn index(&mut self, depth: usize, on: &Name, i: &Index) {
        let mut out = String::from(if i.unique { "unique index" } else { "index" });
        if i.name != i.usual_name(&on.name) {
            let _ = write!(out, " {}", word(&i.name, BEFORE_COLON));
        }
        if i.method != "btree" {
            let _ = write!(out, " using {}", word(&i.method, &[]));
        }
        if i.nulls_equal {
            out += " nulls equal";
        }
        if !i.options.is_empty() {
            let _ = write!(out, " with ({})", i.options.join(", "));
        }
        let parts = i.parts.iter().map(|p| {
            let mut part = match &p.of {
                IndexOf::Column(name) => word(name, &[]),
                IndexOf::Expression(sql) => format!("({sql})"),
            };
            if let Some(collation) = &p.collation {
                let _ = write!(part, " collate {}", named(collation, &[]));
            }
            if let Some(class) = &p.class {
                let _ = write!(part, " class {}", word(class, &[]));
            }
            if p.descending {
                part += " desc";
            }
            match p.nulls_first {
                Some(true) if !p.descending => part += " nulls first",
                Some(false) if p.descending => part += " nulls last",
                _ => {}
            }
            part
        });
        let _ = write!(out, ": {}", parts.collect::<Vec<_>>().join(", "));
        if !i.include.is_empty() {
            let _ = write!(out, " include {}", words(&i.include));
        }
        if let Some(predicate) = &i.predicate {
            let _ = write!(out, " where {predicate}");
        }
        self.line(depth, &out);
        self.note(depth + 1, &i.comment);
    }

    fn item(&mut self, depth: usize, item: &Item<'a>) {
        let inside = depth + 1;
        match item {
            Item::Namespace(s) => {
                self.line(depth, &format!("schema {}", word(&s.name, &[])));
                self.note(inside, &s.comment);
            }
            Item::Extension(e) => {
                let mut out = format!("extension {}", word(&e.name, &[]));
                if e.schema != "public" {
                    let _ = write!(out, " in {}", word(&e.schema, &[]));
                }
                self.line(depth, &out);
            }
            Item::Enum(e) => {
                let values: Vec<_> = e.values.iter().map(|v| word(v, &[])).collect();
                let out = format!("enum {}: {}", named(&e.name, &[]), values.join(" | "));
                self.line(depth, out.trim_end());
                self.note(inside, &e.comment);
            }
            Item::Domain(d) => {
                let mut out = format!("domain {}: {}", named(&d.name, &[]), self.ty(&d.ty));
                if d.nullable {
                    out.push('?');
                }
                if let Some(collation) = &d.collation {
                    let _ = write!(out, " collate {}", named(collation, &[]));
                }
                if let Some(value) = &d.default {
                    let _ = write!(out, " = {}", self.value(value, &d.ty));
                }
                self.line(depth, &out);
                self.note(inside, &d.comment);
                let usual = default_name(&d.name.name, &[] as &[&str], "check");
                for c in &d.checks {
                    self.check(inside, c, &usual);
                }
            }
            Item::Sequence(s) => {
                let mut out = format!("sequence {}: {}", named(&s.name, &[]), self.ty(&s.ty));
                out += &sequence_options(&s.options);
                if let Some((table, column)) = &s.owned_by {
                    let _ = write!(
                        out,
                        " owned by {}({})",
                        named(table, &[]),
                        word(column, &[])
                    );
                }
                self.line(depth, &out);
                self.note(inside, &s.comment);
            }
            Item::Table(t) => {
                self.line(depth, &named(&t.name, ON_TOP));
                self.note(inside, &t.comment);
                if t.unlogged {
                    self.line(inside, "unlogged");
                }
                if let Some((of, rows)) = &t.partition_of {
                    let out = format!("partition of {}: {rows}", named(of, &[]));
                    self.line(inside, &out);
                }
                if let Some(by) = &t.partition_by {
                    self.line(inside, &format!("partition by: {by}"));
                }
                if !t.inherits.is_empty() {
                    let from: Vec<_> = t.inherits.iter().map(|n| named(n, &[])).collect();
                    self.line(inside, &format!("inherits: {}", from.join(", ")));
                }
                if !t.options.is_empty() {
                    self.line(inside, &format!("options: {}", t.options.join(", ")));
                }
            }
            Item::WholeTable(t) => self.table(t),
            Item::Column(t, c) => self.column(depth, t, c, true),
            Item::PrimaryKey(t, k) => {
                let usual = default_name(&t.name.name, &[] as &[&str], "pkey");
                self.key(depth, "key", k, &usual);
            }
            Item::Unique(t, k) => {
                let usual = default_name(&t.name.name, &k.columns, "key");
                self.key(depth, "unique", k, &usual);
            }
            Item::Check(t, c) => {
                let usual = c.usual_name(&t.name.name, &t.columns);
                self.check(depth, c, &usual);
            }
            Item::ForeignKey(t, k) => {
                let mut out = String::from("foreign");
                if k.name != k.usual_name(&t.name.name) {
                    let _ = write!(out, " {}", word(&k.name, BEFORE_COLON));
                }
                let (from, to) = (words(&k.columns), self.target(k));
                let _ = write!(out, ": {from} -> {to}{}", rules(k));
                self.line(depth, &out);
                self.note(inside, &k.comment);
            }
            Item::Constraint(c) => {
                let out = format!("constraint {}: {}", word(&c.name, &[]), c.definition);
                self.line(depth, &out);
                self.note(inside, &c.comment);
            }
            Item::Index(t, i) => self.index(depth, &t.name, i),
            Item::View(v) => {
                let kind = if v.materialized {
                    "materialized view"
                } else {
                    "view"
                };
                self.line(depth, &format!("{kind} {}", named(&v.name, &[])));
                self.note(inside, &v.comment);
                if !v.options.is_empty() {
                    self.line(inside, &format!("options: {}", v.options.join(", ")));
                }
                for i in &v.indexes {
                    self.index(inside, &v.name, i);
                }
                self.line(inside, "sql:");
                self.block(inside + 1, &v.definition);
            }
            Item::Function(f) => {
                let kind = if f.procedure { "procedure" } else { "function" };
                let out = format!("{kind} {}({})", named(&f.name, &[]), f.arguments);
                self.line(depth, &out);
                self.note(inside, &f.comment);
                self.line(inside, "sql:");
                self.block(inside + 1, &f.definition);
            }
            Item::Trigger(t) => {
                let fires = match t.fires {
                    Fires::Usually => "",
                    Fires::Never => " disabled",
                    Fires::OnReplicas => " replica",
                    Fires::Always => " always",
                };
                let (name, on) = (word(&t.name, &[]), named(&t.on, &[]));
                self.line(depth, &format!("trigger {name} on {on}{fires}"));
                self.note(inside, &t.comment);
                self.line(inside, "sql:");
                self.block(inside + 1, &t.definition);
            }
            Item::Other(o) => {
                let (kind, name) = (word(&o.kind, &[]), word(&o.name, &[]));
                self.line(depth, &format!("sql {kind} {name}:"));
                self.block(inside, &o.definition);
            }
        }
    }
}

// ---------------------------------------------------------------------------- parse

/// The schema that a text describes.
pub fn parse(source: &str) -> Result<Schema> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut parser = Parser {
        lines: source.lines().collect(),
        next: 0,
        schema: Schema::default(),
        references: Vec::new(),
        keys: Vec::new(),
        types: Vec::new(),
        seen: HashMap::new(),
    };
    parser.version()?;
    while let Some(line) = parser.line(0)? {
        parser.top(line)?;
    }
    parser.resolve()?;
    let mut schema = parser.schema;
    schema.sort();
    Ok(schema)
}

/// A place in the text, for messages.
#[derive(Clone, Copy, Debug)]
struct At {
    line: usize,
    column: usize,
}

impl At {
    fn error(self, message: impl std::fmt::Display) -> Error {
        let Self { line, column } = self;
        err!(Syntax, "line {line}, column {column}: {message}")
    }
}

/// A line that is being read.
struct Line<'a> {
    number: usize,
    text: &'a str,
    pos: usize,
    indent: usize,
}

/// A type as it is written, before all tables are known.
enum Written {
    Type(Type),
    Enum { values: Vec<String>, list: bool },
    Reference { table: Name, column: Option<String> },
}

impl<'a> Line<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.pos..]
    }

    fn skip(&mut self) {
        let rest = self.rest();
        self.pos += rest.len() - rest.trim_start().len();
        // Behind a space, so that `a#b` is no comment.
        let free = self.pos == 0 || self.text[..self.pos].ends_with(char::is_whitespace);
        if free && self.rest().starts_with('#') {
            self.pos = self.text.len();
        }
    }

    /// Where the next thing is.
    fn at(&self) -> At {
        let rest = self.rest();
        let pos = self.pos + rest.len() - rest.trim_start().len();
        At {
            line: self.number,
            column: self.text[..pos].chars().count() + 1,
        }
    }

    fn error(&self, message: impl std::fmt::Display) -> Error {
        self.at().error(message)
    }

    /// An error that says what is there instead.
    fn expected(&mut self, what: &str) -> Error {
        self.skip();
        let found: String = self
            .rest()
            .chars()
            .take_while(|c| !c.is_whitespace())
            .collect();
        match found.is_empty() {
            true => self.error(format_args!("expected {what}, but the line ends")),
            false => self.error(format_args!("expected {what}, not {found}")),
        }
    }

    fn peek(&mut self, symbol: &str) -> bool {
        self.skip();
        self.rest().starts_with(symbol)
    }

    fn eat(&mut self, symbol: &str) -> bool {
        let found = self.peek(symbol);
        if found {
            self.pos += symbol.len();
        }
        found
    }

    fn need(&mut self, symbol: &str) -> Result<()> {
        match self.eat(symbol) {
            true => Ok(()),
            false => Err(self.expected(symbol)),
        }
    }

    /// The next word without quotes, if there is one.
    fn plain(&mut self) -> Option<&'a str> {
        self.skip();
        let rest = self.rest();
        let end = rest.find(|c: char| !is_word(c)).unwrap_or(rest.len());
        (end > 0).then(|| &rest[..end])
    }

    /// Takes this word if it is the next one.
    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.plain() == Some(word);
        if found {
            self.pos += word.len();
        }
        found
    }

    fn need_word(&mut self, word: &str) -> Result<()> {
        match self.eat_word(word) {
            true => Ok(()),
            false => Err(self.expected(word)),
        }
    }

    /// A text in quotes.
    fn string(&mut self) -> Result<String> {
        let start = self.at();
        self.need("\"")?;
        let mut out = String::new();
        let mut chars = self.rest().char_indices();
        while let Some((at, c)) = chars.next() {
            match c {
                '"' => {
                    self.pos += at + 1;
                    return Ok(out);
                }
                '\\' => match chars.next().map(|(_, c)| c) {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(c @ ('"' | '\\')) => out.push(c),
                    Some('u') => {
                        let hex: String = chars
                            .by_ref()
                            .map(|(_, c)| c)
                            .take_while(|c| *c != '}')
                            .collect();
                        let code = hex.strip_prefix('{');
                        let code = code.and_then(|hex| u32::from_str_radix(hex, 16).ok());
                        match code.and_then(char::from_u32) {
                            Some(c) => out.push(c),
                            None => {
                                self.pos += at;
                                return Err(self.error("expected a letter such as \\u{e9}"));
                            }
                        }
                    }
                    _ => {
                        self.pos += at;
                        return Err(self.error(r#"only \" \\ \n \r \t and \u{…} can follow \"#));
                    }
                },
                c => out.push(c),
            }
        }
        Err(start.error("this text has no closing \""))
    }

    /// A name, with quotes or without.
    fn name(&mut self, what: &str) -> Result<String> {
        if self.peek("\"") {
            return self.string();
        }
        match self.plain() {
            Some(word) if !word.starts_with(|c: char| c.is_numeric()) => {
                self.pos += word.len();
                Ok(word.into())
            }
            _ => Err(self.expected(what)),
        }
    }

    /// `items` or `app.items`.
    fn full_name(&mut self, what: &str) -> Result<Name> {
        let first = self.name(what)?;
        if !self.rest().starts_with('.') {
            return Ok(Name::public(first));
        }
        self.pos += 1;
        Ok(Name::new(first, self.name(what)?))
    }

    fn names(&mut self, what: &str) -> Result<Vec<String>> {
        let mut names = vec![self.name(what)?];
        while self.eat(",") {
            names.push(self.name(what)?);
        }
        Ok(names)
    }

    fn names_in_brackets(&mut self) -> Result<Vec<String>> {
        self.need("(")?;
        let names = self.names("a column")?;
        self.need(")")?;
        Ok(names)
    }

    fn number(&mut self) -> Result<i64> {
        self.skip();
        let rest = self.rest();
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '-')
            .unwrap_or(rest.len());
        match rest[..end].parse() {
            Ok(n) => {
                self.pos += end;
                Ok(n)
            }
            Err(_) => Err(self.expected("a number")),
        }
    }

    /// SQL in brackets, without them.
    fn brackets(&mut self) -> Result<String> {
        self.skip();
        match text::enclosed(self.rest()) {
            Some(len) => {
                let sql = &self.rest()[1..len - 1];
                self.pos += len;
                Ok(sql.trim().into())
            }
            None if self.peek("(") => Err(self.error("this bracket is never closed")),
            None => Err(self.expected("(")),
        }
    }

    /// The rest of the line, as SQL.
    fn sql(&mut self) -> Result<String> {
        let rest = self.rest().trim();
        if rest.is_empty() {
            return Err(self.error("expected SQL, but the line ends"));
        }
        self.pos = self.text.len();
        Ok(rest.into())
    }

    /// `a=1, b=2`
    fn options(&mut self) -> Result<Vec<String>> {
        let options = self.sql()?;
        let mut options: Vec<_> = options.split(',').map(|o| o.trim().to_string()).collect();
        options.sort();
        Ok(options)
    }

    fn end(&mut self) -> Result<()> {
        self.skip();
        match self.rest().is_empty() {
            true => Ok(()),
            false => Err(self.expected("the end of the line")),
        }
    }

    fn sequence_option(&mut self, o: &mut SequenceOptions) -> Result<bool> {
        for (name, value) in [
            ("start", &mut o.start),
            ("step", &mut o.step),
            ("min", &mut o.min),
            ("max", &mut o.max),
            ("cache", &mut o.cache),
        ] {
            if self.eat_word(name) {
                *value = Some(self.number()?);
                return Ok(true);
            }
        }
        if self.eat_word("cycle") {
            o.cycle = true;
            return Ok(true);
        }
        Ok(false)
    }

    fn timing(&mut self, timing: &mut Timing) -> bool {
        for (word, value) in [
            ("deferrable", Timing::Deferrable),
            ("deferred", Timing::Deferred),
        ] {
            if self.eat_word(word) {
                *timing = value;
                return true;
            }
        }
        false
    }

    /// One of the rules behind a reference.
    fn rule(&mut self, k: &mut ForeignKey) -> Result<bool> {
        if self.eat_word("on") {
            let delete = match () {
                () if self.eat_word("delete") => true,
                () if self.eat_word("update") => false,
                () => return Err(self.expected("delete or update")),
            };
            let found = Action::ALL.iter().find(|(_, name)| {
                let mut words = name.split(' ');
                let before = self.pos;
                let all = words.all(|w| self.eat_word(w));
                if !all {
                    self.pos = before;
                }
                all
            });
            let Some((action, _)) = found else {
                return Err(self.expected("cascade, restrict, set null, set default or no action"));
            };
            if !delete {
                k.on_update = *action;
                return Ok(true);
            }
            k.on_delete = *action;
            let sets = matches!(action, Action::SetNull | Action::SetDefault);
            if sets && self.peek("(") {
                k.on_delete_columns = self.names_in_brackets()?;
            }
            return Ok(true);
        }
        if self.eat_word("match") {
            self.need_word("full")?;
            k.match_full = true;
            return Ok(true);
        }
        if self.eat_word("not") {
            self.need_word("valid")?;
            k.not_valid = true;
            return Ok(true);
        }
        Ok(self.timing(&mut k.timing))
    }

    fn ty(&mut self) -> Result<Written> {
        if self.eat("->") {
            let table = self.full_name("a table")?;
            let column = match self.peek("(") {
                true => {
                    let at = self.at();
                    let mut names = self.names_in_brackets()?;
                    if names.len() > 1 {
                        return Err(at.error("several columns need a line of their own: foreign"));
                    }
                    names.pop()
                }
                false => None,
            };
            return Ok(Written::Reference { table, column });
        }
        if self.eat("[") {
            let at = self.at();
            let of = self.ty()?;
            self.need("]")?;
            return match of {
                Written::Type(ty) => Ok(Written::Type(Type::List(Box::new(ty)))),
                Written::Enum {
                    values,
                    list: false,
                } => Ok(Written::Enum { values, list: true }),
                Written::Enum { .. } => {
                    Err(at.error("a list of lists is a list: write only one ["))
                }
                Written::Reference { .. } => {
                    Err(at.error("a list cannot belong to rows of another table"))
                }
            };
        }
        let in_quotes = self.peek("\"");
        let at = self.at();
        let first = self.name("a type")?;
        if self.peek("|") {
            let mut values = vec![first];
            while self.eat("|") {
                let at = self.at();
                let value = self.name("a word")?;
                if values.contains(&value) {
                    return Err(at.error(format_args!("{value} is there twice")));
                }
                values.push(value);
            }
            return Ok(Written::Enum {
                values,
                list: false,
            });
        }
        let args = |line: &mut Self| match line.rest().starts_with('(') {
            true => line.brackets().map(Some),
            false => Ok(None),
        };
        if self.rest().starts_with('.') {
            self.pos += 1;
            let quoted = self.peek("\"");
            let second = self.name("a type")?;
            let args = args(self)?;
            if first != "pg" || in_quotes {
                let name = Name::new(first, second);
                return Ok(Written::Type(Type::Named { name, args }));
            }
            return Ok(Written::Type(match second.as_str() {
                "char" if !quoted => text::catalog_type("bpchar", args.as_deref()),
                name => text::catalog_type(name, args.as_deref()),
            }));
        }
        let args = args(self)?;
        let known = TYPES.iter().find(|(name, _)| *name == first && !in_quotes);
        let ty = match (known, &args) {
            (Some(("str", _)), Some(n)) => text::catalog_type("varchar", Some(n)),
            (Some((_, name)), args) => text::catalog_type(name, args.as_deref()),
            (None, _) => {
                let name = Name::public(first);
                return Ok(Written::Type(Type::Named { name, args }));
            }
        };
        let takes = |ty: &Type| match ty {
            Type::Decimal(given) => given.is_some(),
            Type::VarChar(given) => given.is_some(),
            Type::Timestamp { precision, .. } => precision.is_some(),
            _ => false,
        };
        if args.is_some() && !takes(&ty) {
            return Err(at.error(format_args!("{first} cannot have that in brackets")));
        }
        Ok(Written::Type(ty))
    }

    fn value(&mut self) -> Result<Value> {
        if self.peek("\"") {
            return self.string().map(Value::Text);
        }
        if self.eat("[") {
            self.need("]")?;
            return Ok(Value::EmptyList);
        }
        let rest = self.rest();
        let part = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
        let token = &rest[..rest.find(|c| !part(c)).unwrap_or(rest.len())];
        if token.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '.') {
            if token.parse::<f64>().is_err() {
                return Err(self.expected("a number"));
            }
            self.pos += token.len();
            return Ok(Value::Number(token.into()));
        }
        let at = self.at();
        let word = self.name("a value")?;
        Ok(match word.as_str() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            "now" => Value::Now,
            "random" => Value::RandomUuid,
            "sql" => Value::Sql(self.sql()?),
            "null" => {
                return Err(at.error("without a default, it is empty anyway: leave = null out"));
            }
            _ => Value::Text(word),
        })
    }
}

/// A foreign key that waits for its target.
struct Reference {
    at: At,
    table: usize,
    key: usize,
    /// The column that gets the type of the target.
    column: Option<usize>,
}

struct Parser<'a> {
    lines: Vec<&'a str>,
    next: usize,
    schema: Schema,
    references: Vec<Reference>,
    /// Columns that have to be there: table, place, names.
    keys: Vec<(usize, At, Vec<String>)>,
    /// Types that have to be there.
    types: Vec<(At, Name)>,
    /// Where something was first.
    seen: HashMap<String, usize>,
}

const LATER: &str = "belongs to migrations, which this version of drain does not have yet";

impl<'a> Parser<'a> {
    /// The next line that says something, if it is at least this far to the right.
    /// Those of a block have to be equally far.
    fn line(&mut self, least: usize) -> Result<Option<Line<'a>>> {
        while let Some(text) = self.lines.get(self.next) {
            let inside = text.trim_start();
            if inside.is_empty() || inside.starts_with('#') {
                self.next += 1;
                continue;
            }
            let indent = text.len() - inside.len();
            let line = Line {
                number: self.next + 1,
                text: text.trim_end(),
                pos: indent,
                indent,
            };
            if text[..indent].contains(|c| c != ' ') {
                return Err(line.error("only spaces can stand before a line, no tabs"));
            }
            if indent < least {
                return Ok(None);
            }
            if least == 0 && indent > 0 {
                return Err(line.error("this line belongs to nothing: it is too far to the right"));
            }
            self.next += 1;
            return Ok(Some(line));
        }
        Ok(None)
    }

    /// Does something with every line that is further to the right than `outer`.
    fn inside(
        &mut self,
        outer: usize,
        mut each: impl FnMut(&mut Self, &mut Line<'a>) -> Result<()>,
    ) -> Result<()> {
        let mut depth = None;
        while let Some(mut line) = self.line(outer + 1)? {
            if *depth.get_or_insert(line.indent) != line.indent {
                return Err(line.error("this line is not below the one before it"));
            }
            each(self, &mut line)?;
        }
        Ok(())
    }

    /// Lines of SQL that are further to the right than `outer`.
    fn block(&mut self, outer: &Line) -> Result<String> {
        let mut lines: Vec<&str> = Vec::new();
        let mut indent = 0;
        while let Some(text) = self.lines.get(self.next) {
            let inside = text.trim_start_matches(' ');
            let depth = text.len() - inside.len();
            if inside.trim_end().is_empty() && depth <= indent {
                lines.push("");
            } else if depth <= outer.indent {
                break;
            } else {
                if indent == 0 {
                    lines.clear();
                    indent = depth;
                }
                if depth < indent {
                    let at = At {
                        line: self.next + 1,
                        column: depth + 1,
                    };
                    return Err(at.error("this line is further to the left than the SQL begins"));
                }
                lines.push(&text[indent..]);
            }
            self.next += 1;
        }
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        match lines.is_empty() {
            true => Err(outer.at().error("expected SQL in the lines below")),
            false => Ok(lines.join("\n")),
        }
    }

    /// Fails if there has been one before.
    fn once(&mut self, at: At, what: String) -> Result<()> {
        if let Some(line) = self.seen.get(&what) {
            return Err(at.error(format_args!("{what} is already in line {line}")));
        }
        self.seen.insert(what, at.line);
        Ok(())
    }

    fn version(&mut self) -> Result<()> {
        let Some(mut line) = self.line(0)? else {
            return Ok(());
        };
        let is_version = line.eat_word("drn") && !line.rest().is_empty();
        if !is_version {
            self.next -= 1;
            return Ok(());
        }
        let version = line.number()?;
        if version != i64::from(VERSION) {
            let e = err!(
                Incompatible,
                "line {}: this is version {version} of the format, and this drain reads version {VERSION}",
                line.number
            );
            return Err(e.with_hint("drain update installs the latest version"));
        }
        line.end()
    }

    fn note(line: &mut Line, comment: &mut Option<String>) -> Result<()> {
        line.need(":")?;
        let rest = line.rest().trim();
        *comment = Some(match rest.starts_with('"') {
            true => {
                let text = line.string()?;
                line.end()?;
                text
            }
            false if rest.is_empty() => return Err(line.error("expected a text")),
            false => rest.into(),
        });
        Ok(())
    }

    /// Lines below something that can only have a note.
    fn only_note(&mut self, outer: &Line) -> Result<Option<String>> {
        let mut comment = None;
        self.inside(outer.indent, |_, line| match line.eat_word("note") {
            true => Self::note(line, &mut comment),
            false => Err(line.expected("note")),
        })?;
        Ok(comment)
    }

    fn top(&mut self, mut line: Line<'a>) -> Result<()> {
        let at = line.at();
        let first = line.plain().filter(|w| ON_TOP.contains(w));
        let Some(first) = first.filter(|w| line.rest().len() > w.len()) else {
            return self.table(line);
        };
        line.pos += first.len();
        match first {
            "schema" => {
                let name = line.name("a name")?;
                line.end()?;
                self.once(at, format!("schema {name}"))?;
                let comment = self.only_note(&line)?;
                self.schema.schemas.push(Namespace { name, comment });
            }
            "extension" => {
                let name = line.name("a name")?;
                let schema = match line.eat_word("in") {
                    true => line.name("a schema")?,
                    false => "public".into(),
                };
                line.end()?;
                self.once(at, format!("extension {name}"))?;
                self.schema.extensions.push(Extension { name, schema });
            }
            "enum" => {
                let name = line.full_name("a name")?;
                line.need(":")?;
                let mut values = Vec::new();
                line.skip();
                while !line.rest().is_empty() {
                    values.push(line.name("a word")?);
                    if !line.eat("|") {
                        break;
                    }
                }
                line.end()?;
                self.once(at, format!("type {name}"))?;
                let comment = self.only_note(&line)?;
                self.schema.enums.push(Enum {
                    name,
                    values,
                    comment,
                });
            }
            "domain" => self.domain(line)?,
            "sequence" => {
                let name = line.full_name("a name")?;
                line.need(":")?;
                let type_at = line.at();
                let Written::Type(ty) = line.ty()? else {
                    return Err(type_at.error("expected smallint, int or bigint"));
                };
                let mut options = SequenceOptions::default();
                let mut owned_by = None;
                loop {
                    if line.eat_word("owned") {
                        line.need_word("by")?;
                        let table = line.full_name("a table")?;
                        let column = line.names_in_brackets()?.swap_remove(0);
                        owned_by = Some((table, column));
                    } else if !line.sequence_option(&mut options)? {
                        break;
                    }
                }
                line.end()?;
                self.once(at, format!("table, view or sequence {name}"))?;
                let comment = self.only_note(&line)?;
                self.schema.sequences.push(Sequence {
                    name,
                    ty,
                    options,
                    owned_by,
                    comment,
                });
            }
            "view" => self.view(line, false)?,
            "materialized" => {
                line.need_word("view")?;
                self.view(line, true)?;
            }
            "function" | "procedure" => {
                let name = line.full_name("a name")?;
                let arguments = line.brackets()?;
                line.end()?;
                self.once(at, format!("function {name}({arguments})"))?;
                let (definition, comment) = self.definition(&line)?;
                self.schema.functions.push(Function {
                    name,
                    arguments,
                    procedure: first == "procedure",
                    definition,
                    comment,
                });
            }
            "trigger" => {
                let name = line.name("a name")?;
                line.need_word("on")?;
                let on = line.full_name("a table")?;
                let fires = match () {
                    () if line.eat_word("disabled") => Fires::Never,
                    () if line.eat_word("replica") => Fires::OnReplicas,
                    () if line.eat_word("always") => Fires::Always,
                    () => Fires::Usually,
                };
                line.end()?;
                self.once(at, format!("trigger {name} on {on}"))?;
                let (definition, comment) = self.definition(&line)?;
                self.schema.triggers.push(Trigger {
                    name,
                    on,
                    definition,
                    fires,
                    comment,
                });
            }
            "sql" => {
                let kind = line.name("what it is, such as policy")?;
                let name = line.name("a name")?;
                line.need(":")?;
                line.end()?;
                self.once(at, format!("{kind} {name}"))?;
                let definition = self.block(&line)?;
                self.schema.other.push(Other {
                    kind,
                    name,
                    definition,
                });
            }
            "drn" => return Err(at.error("the version can only be in the first line")),
            _ => return Err(at.error(format_args!("{first} {LATER}"))),
        }
        Ok(())
    }

    /// `sql:` and a note.
    fn definition(&mut self, outer: &Line) -> Result<(String, Option<String>)> {
        let (mut sql, mut comment) = (None, None);
        self.inside(outer.indent, |parser, line| {
            if line.eat_word("note") {
                return Self::note(line, &mut comment);
            }
            if !line.eat_word("sql") {
                return Err(line.expected("sql or note"));
            }
            line.need(":")?;
            line.end()?;
            sql = Some(parser.block(line)?);
            Ok(())
        })?;
        match sql {
            Some(sql) => Ok((sql, comment)),
            None => Err(outer.error("expected sql: in the lines below")),
        }
    }

    fn domain(&mut self, mut line: Line<'a>) -> Result<()> {
        let at = line.at();
        let name = line.full_name("a name")?;
        line.need(":")?;
        let type_at = line.at();
        let Written::Type(ty) = line.ty()? else {
            return Err(type_at.error("expected a type with a name"));
        };
        self.needs_type(type_at, &ty);
        let mut d = Domain {
            nullable: line.eat("?"),
            name,
            ty,
            default: None,
            collation: None,
            checks: Vec::new(),
            comment: None,
        };
        if line.eat_word("collate") {
            d.collation = Some(line.full_name("a collation")?);
        }
        if line.eat("=") {
            d.default = Some(line.value()?);
        }
        line.end()?;
        self.once(at, format!("type {}", d.name))?;
        let usual = default_name(&d.name.name, &[] as &[&str], "check");
        let (checks, comment) = (&mut d.checks, &mut d.comment);
        self.inside(line.indent, |parser, line| {
            if line.eat_word("note") {
                return Self::note(line, comment);
            }
            if !line.eat_word("check") {
                return Err(line.expected("check or note"));
            }
            let mut check = parser.check(line)?;
            if check.name.is_empty() {
                check.name = unused(&usual, checks.iter().map(|c| c.name.as_str()));
            }
            checks.push(check);
            Ok(())
        })?;
        self.schema.domains.push(d);
        Ok(())
    }

    /// What stands between the kind of a line and its colon, if it is a name.
    fn own_name(line: &mut Line) -> Result<String> {
        let given = line.peek("\"") || line.plain().is_some_and(|w| !BEFORE_COLON.contains(&w));
        if given {
            line.name("a name")
        } else {
            Ok(String::new())
        }
    }

    fn check(&mut self, line: &mut Line<'a>) -> Result<Check> {
        let mut check = Check {
            name: Self::own_name(line)?,
            expression: String::new(),
            no_inherit: false,
            not_valid: false,
            comment: None,
        };
        loop {
            if line.eat_word("no") {
                line.need_word("inherit")?;
                check.no_inherit = true;
            } else if line.eat_word("not") {
                line.need_word("valid")?;
                check.not_valid = true;
            } else {
                break;
            }
        }
        line.need(":")?;
        check.expression = text::expression(&line.sql()?);
        check.comment = self.only_note(line)?;
        Ok(check)
    }

    fn view(&mut self, mut line: Line<'a>, materialized: bool) -> Result<()> {
        let at = line.at();
        let name = line.full_name("a name")?;
        line.end()?;
        self.once(at, format!("table, view or sequence {name}"))?;
        let mut v = View {
            name,
            materialized,
            definition: String::new(),
            options: Vec::new(),
            indexes: Vec::new(),
            comment: None,
        };
        self.inside(line.indent, |parser, line| {
            if line.eat_word("note") {
                return Self::note(line, &mut v.comment);
            }
            if line.eat_word("options") {
                line.need(":")?;
                v.options = line.options()?;
                return Ok(());
            }
            if line.eat_word("sql") {
                line.need(":")?;
                line.end()?;
                v.definition = parser.block(line)?;
                return Ok(());
            }
            let unique = line.eat_word("unique");
            if !line.eat_word("index") {
                return Err(line.expected("sql, index, options or note"));
            }
            let index = parser.index(line, unique, &v.name.name, &v.indexes)?;
            v.indexes.push(index);
            Ok(())
        })?;
        if v.definition.is_empty() {
            return Err(line.error("expected sql: in the lines below"));
        }
        self.schema.views.push(v);
        Ok(())
    }

    fn index(
        &mut self,
        line: &mut Line<'a>,
        unique: bool,
        table: &str,
        others: &[Index],
    ) -> Result<Index> {
        let mut i = Index {
            name: Self::own_name(line)?,
            unique,
            nulls_equal: false,
            method: "btree".into(),
            parts: Vec::new(),
            include: Vec::new(),
            options: Vec::new(),
            predicate: None,
            comment: None,
        };
        loop {
            if line.eat_word("using") {
                i.method = line.name("a kind of index, such as gin")?;
            } else if line.eat_word("nulls") {
                line.need_word("equal")?;
                i.nulls_equal = true;
            } else if line.eat_word("with") {
                let options = line.brackets()?;
                i.options = options.split(',').map(|o| o.trim().to_string()).collect();
            } else {
                break;
            }
        }
        line.need(":")?;
        loop {
            let of = match line.peek("(") {
                true => IndexOf::Expression(text::expression(&line.brackets()?)),
                false => IndexOf::Column(line.name("a column")?),
            };
            let mut part = IndexPart {
                of,
                collation: None,
                class: None,
                descending: false,
                nulls_first: None,
            };
            if line.eat_word("collate") {
                part.collation = Some(line.full_name("a collation")?);
            }
            if line.eat_word("class") {
                part.class = Some(line.name("an operator class")?);
            }
            part.descending = line.eat_word("desc");
            if line.eat_word("nulls") {
                let first = line.eat_word("first");
                if !first {
                    line.need_word("last")?;
                }
                part.nulls_first = (first != part.descending).then_some(first);
            }
            i.parts.push(part);
            if !line.eat(",") {
                break;
            }
        }
        if line.eat_word("include") {
            i.include = line.names("a column")?;
        }
        if line.eat_word("where") {
            i.predicate = Some(text::expression(&line.sql()?));
        }
        line.end()?;
        i.comment = self.only_note(line)?;
        if i.name.is_empty() {
            i.name = unused(&i.usual_name(table), others.iter().map(|i| i.name.as_str()));
        }
        Ok(i)
    }

    fn needs_type(&mut self, at: At, ty: &Type) {
        if let Type::Named { name, .. } = ty.element() {
            self.types.push((at, name.clone()));
        }
    }

    fn table(&mut self, mut line: Line<'a>) -> Result<()> {
        let at = line.at();
        let name = line.full_name("the name of a table")?;
        if line.peek(":") {
            return Err(line.error(
                "only names of tables stand on the left; columns are below them, further to the right",
            ));
        }
        line.end()?;
        self.once(at, format!("table, view or sequence {name}"))?;
        let number = self.schema.tables.len();
        self.schema.tables.push(Table::new(name));
        let mut t = self.schema.tables[number].clone();
        self.inside(line.indent, |parser, line| {
            let at = line.at();
            let first = line.plain().filter(|w| IN_TABLE.contains(w));
            let Some(first) = first else {
                return parser.column(line, number, &mut t);
            };
            line.pos += first.len();
            match first {
                "note" => Self::note(line, &mut t.comment),
                "unlogged" => {
                    t.unlogged = true;
                    line.end()
                }
                "options" => {
                    line.need(":")?;
                    t.options = line.options()?;
                    Ok(())
                }
                "inherits" => {
                    line.need(":")?;
                    t.inherits.push(line.full_name("a table")?);
                    while line.eat(",") {
                        t.inherits.push(line.full_name("a table")?);
                    }
                    line.end()
                }
                "partition" => {
                    if line.eat_word("by") {
                        line.need(":")?;
                        t.partition_by = Some(line.sql()?);
                        return Ok(());
                    }
                    line.need_word("of")?;
                    let of = line.full_name("a table")?;
                    line.need(":")?;
                    t.partition_of = Some((of, line.sql()?));
                    Ok(())
                }
                "unique" if line.eat_word("index") => {
                    let index = parser.index(line, true, &t.name.name, &t.indexes)?;
                    parser.index_columns(number, at, &index);
                    t.indexes.push(index);
                    Ok(())
                }
                "index" => {
                    let index = parser.index(line, false, &t.name.name, &t.indexes)?;
                    parser.index_columns(number, at, &index);
                    t.indexes.push(index);
                    Ok(())
                }
                "key" | "unique" => parser.key(line, number, &mut t, first == "key"),
                "check" => {
                    let check = parser.check(line)?;
                    t.checks.push(check);
                    Ok(())
                }
                "constraint" => {
                    let name = line.name("a name")?;
                    line.need(":")?;
                    let definition = text::expression(&line.sql()?);
                    let comment = parser.only_note(line)?;
                    t.constraints.push(Constraint {
                        name,
                        definition,
                        comment,
                    });
                    Ok(())
                }
                "foreign" => parser.foreign(line, number, &mut t),
                _ => Err(at.error(format_args!(
                    "{first} {LATER}; for a column, write \"{first}\""
                ))),
            }
        })?;
        // Their names depend on the columns, which may come later.
        for i in 0..t.checks.len() {
            if t.checks[i].name.is_empty() {
                let usual = t.checks[i].usual_name(&t.name.name, &t.columns);
                t.checks[i].name = unused(&usual, t.checks.iter().map(|c| c.name.as_str()));
            }
        }
        self.schema.tables[number] = t;
        Ok(())
    }

    fn index_columns(&mut self, table: usize, at: At, index: &Index) {
        let columns = index.parts.iter().filter_map(|p| match &p.of {
            IndexOf::Column(name) => Some(name.clone()),
            IndexOf::Expression(_) => None,
        });
        let all = columns.chain(index.include.iter().cloned()).collect();
        self.keys.push((table, at, all));
    }

    fn key(
        &mut self,
        line: &mut Line<'a>,
        number: usize,
        t: &mut Table,
        primary: bool,
    ) -> Result<()> {
        let at = line.at();
        let mut k = Key::new(Self::own_name(line)?, Vec::new());
        loop {
            if line.eat_word("nulls") {
                line.need_word("equal")?;
                k.nulls_equal = true;
            } else if !line.timing(&mut k.timing) {
                break;
            }
        }
        line.need(":")?;
        k.columns = line.names("a column")?;
        if line.eat_word("include") {
            k.include = line.names("a column")?;
        }
        line.end()?;
        k.comment = self.only_note(line)?;
        let all = k.columns.iter().chain(&k.include).cloned().collect();
        self.keys.push((number, at, all));
        self.add_key(at, t, k, primary)
    }

    fn add_key(&mut self, at: At, t: &mut Table, mut k: Key, primary: bool) -> Result<()> {
        let table = &t.name.name;
        if !primary {
            if k.name.is_empty() {
                let usual = default_name(table, &k.columns, "key");
                k.name = unused(&usual, t.uniques.iter().map(|k| k.name.as_str()));
            }
            t.uniques.push(k);
            return Ok(());
        }
        if t.primary_key.is_some() {
            return Err(at.error(format_args!(
                "{table} has a key already; one of several columns has a line of its own: key: a, b"
            )));
        }
        if k.name.is_empty() {
            k.name = default_name(table, &[] as &[&str], "pkey");
        }
        t.primary_key = Some(k);
        Ok(())
    }

    fn add_foreign_key(
        &mut self,
        at: At,
        number: usize,
        t: &mut Table,
        mut k: ForeignKey,
        column: Option<usize>,
    ) {
        if k.name.is_empty() {
            let usual = k.usual_name(&t.name.name);
            k.name = unused(&usual, t.foreign_keys.iter().map(|k| k.name.as_str()));
        }
        self.references.push(Reference {
            at,
            table: number,
            key: t.foreign_keys.len(),
            column,
        });
        t.foreign_keys.push(k);
    }

    fn foreign(&mut self, line: &mut Line<'a>, number: usize, t: &mut Table) -> Result<()> {
        let at = line.at();
        let name = Self::own_name(line)?;
        line.need(":")?;
        let columns = line.names("a column")?;
        line.need("->")?;
        let table = line.full_name("a table")?;
        let mut k = new_foreign_key(name, columns, table);
        if line.peek("(") {
            k.target = line.names_in_brackets()?;
        }
        while line.rule(&mut k)? {}
        line.end()?;
        k.comment = self.only_note(line)?;
        self.keys.push((number, at, k.columns.clone()));
        self.add_foreign_key(at, number, t, k, None);
        Ok(())
    }

    fn column(&mut self, line: &mut Line<'a>, number: usize, t: &mut Table) -> Result<()> {
        let at = line.at();
        let name = line.name("a column")?;
        line.need(":")?;
        line.skip();
        let type_at = line.at();
        let mut reference = None;
        let ty = match line.ty()? {
            Written::Type(ty) => ty,
            Written::Enum { values, list } => {
                let of = enum_of(&t.name, &name);
                self.once(type_at, format!("type {of}"))?;
                self.schema.enums.push(Enum {
                    name: of.clone(),
                    values,
                    comment: None,
                });
                let ty = Type::named(of);
                if list { Type::List(Box::new(ty)) } else { ty }
            }
            Written::Reference { table, column } => {
                let mut k = new_foreign_key(String::new(), vec![name.clone()], table);
                k.target.extend(column);
                reference = Some(k);
                // `resolve` puts the right one here.
                Type::Text
            }
        };
        self.needs_type(type_at, &ty);
        if t.column(&name).is_some() {
            return Err(at.error(format_args!("{} has a column {name} already", t.name)));
        }
        let mut c = Column::new(name, ty);
        c.nullable = line.eat("?");
        loop {
            let word_at = line.at();
            if line.eat_word("key") || line.eat_word("unique") {
                let primary = line.text[..line.pos].ends_with("key");
                let key = Key::new("", vec![c.name.clone()]);
                self.add_key(word_at, t, key, primary)?;
            } else if line.eat_word("collate") {
                c.collation = Some(line.full_name("a collation")?);
            } else if line.eat_word("auto") {
                c.auto = Some(self.auto(line, t, &c.name)?);
            } else if line.eat("=") {
                c.default = Some(line.value()?);
            } else if line.eat_word("computed") || line.eat_word("virtual") {
                let stored = line.text[..line.pos].ends_with("computed");
                let expression = text::expression(&line.sql()?);
                c.computed = Some(Computed { expression, stored });
            } else if line.eat_word("was") {
                return Err(word_at.error(format_args!("was {LATER}")));
            } else {
                let ruled = match &mut reference {
                    Some(k) => line.rule(k)?,
                    None => false,
                };
                if !ruled {
                    break;
                }
            }
        }
        line.end()?;
        let given = [c.default.is_some(), c.auto.is_some(), c.computed.is_some()];
        if given.iter().filter(|given| **given).count() > 1 {
            return Err(
                at.error("a column has a default, or counts, or is computed: only one of them")
            );
        }
        self.inside(line.indent, |_, line| {
            if line.eat_word("note") {
                return Self::note(line, &mut c.comment);
            }
            for word in ["up", "down", "was"] {
                if line.plain() == Some(word) {
                    return Err(line.error(format_args!("{word} {LATER}")));
                }
            }
            Err(line.expected("note"))
        })?;
        if let Some(k) = reference {
            self.add_foreign_key(type_at, number, t, k, Some(t.columns.len()));
        }
        t.columns.push(c);
        Ok(())
    }

    fn auto(&mut self, line: &mut Line, t: &Table, column: &str) -> Result<Auto> {
        let kind = match () {
            () if line.eat_word("always") => AutoKind::Always,
            () if line.eat_word("serial") => AutoKind::Serial,
            () => AutoKind::ByDefault,
        };
        let usual = default_name(&t.name.name, &[column], "seq");
        let mut auto = Auto {
            kind,
            sequence: Name::new(&t.name.schema, usual),
            options: SequenceOptions::default(),
        };
        loop {
            if line.eat_word("name") {
                auto.sequence = line.full_name("a name")?;
            } else if !line.sequence_option(&mut auto.options)? {
                return Ok(auto);
            }
        }
    }

    /// Checks and completes what depends on other tables.
    fn resolve(&mut self) -> Result<()> {
        let s = &mut self.schema;
        for (number, at, columns) in &self.keys {
            let t = &s.tables[*number];
            let missing = columns.iter().find(|c| t.column(c).is_none());
            // They may come from another table.
            if let Some(missing) =
                missing.filter(|_| t.inherits.is_empty() && t.partition_of.is_none())
            {
                return Err(at.error(format_args!("{} has no column {missing}", t.name)));
            }
        }
        for r in &self.references {
            let k = &s.tables[r.table].foreign_keys[r.key];
            let Some(target) = s.table(&k.table) else {
                return Err(r.at.error(format_args!("there is no table {}", k.table)));
            };
            let columns = match (&k.target[..], &target.primary_key) {
                ([], Some(key)) => key.columns.clone(),
                ([], None) => {
                    let message = format_args!(
                        "{0} has no key, so say which column: -> {0}(column)",
                        k.table
                    );
                    return Err(r.at.error(message));
                }
                (given, _) => given.to_vec(),
            };
            if let Some(missing) = columns.iter().find(|c| target.column(c).is_none())
                && target.inherits.is_empty()
            {
                return Err(r
                    .at
                    .error(format_args!("{} has no column {missing}", k.table)));
            }
            if columns.len() != k.columns.len() {
                let (from, to) = (k.columns.len(), columns.len());
                let message = format_args!("{from} columns cannot refer to {to} of {}", k.table);
                return Err(r.at.error(message));
            }
            s.tables[r.table].foreign_keys[r.key].target = columns;
        }
        // A reference may lead to another one.
        let mut open: Vec<&Reference> = self
            .references
            .iter()
            .filter(|r| r.column.is_some())
            .collect();
        let place = |s: &Schema, r: &Reference| {
            let k = &s.tables[r.table].foreign_keys[r.key];
            let table = s.tables.iter().position(|t| t.name == k.table)?;
            let column = s.tables[table]
                .columns
                .iter()
                .position(|c| c.name == k.target[0])?;
            Some((table, column))
        };
        while !open.is_empty() {
            let waiting: HashSet<_> = open.iter().map(|r| (r.table, r.column)).collect();
            let before = open.len();
            open.retain(|r| {
                let Some((table, column)) = place(s, r) else {
                    return false;
                };
                if waiting.contains(&(table, Some(column))) {
                    return true;
                }
                let ty = s.tables[table].columns[column].ty.clone();
                if let Some(own) = r.column {
                    s.tables[r.table].columns[own].ty = ty;
                }
                false
            });
            if open.len() == before {
                return Err(open[0]
                    .at
                    .error("these references lead in a circle, so no column has a type"));
            }
        }
        // The same value may be written in several ways.
        for t in &mut s.tables {
            for c in &mut t.columns {
                let value = c.default.take();
                c.default = value.and_then(|v| text::settled(v, &c.ty));
            }
        }
        for d in &mut s.domains {
            let value = d.default.take();
            d.default = value.and_then(|v| text::settled(v, &d.ty));
        }
        for (at, name) in &self.types {
            let in_sql = |o: &Other| o.definition.contains(&name.name);
            let known = s.find_enum(name).is_some()
                || s.find_domain(name).is_some()
                || s.table(name).is_some()
                // Nobody knows here what an extension brings.
                || !s.extensions.is_empty()
                || s.other.iter().any(in_sql);
            if !known {
                let shown = TYPES
                    .iter()
                    .map(|(name, _)| *name)
                    .collect::<Vec<_>>()
                    .join(", ");
                let e = at.error(format_args!("there is no type {name}"));
                return Err(e.with_hint(format!(
                    "the types are {shown}; others of PostgreSQL begin with pg., as in pg.inet; enum {name}: a | b makes one"
                )));
            }
        }
        Ok(())
    }
}

fn new_foreign_key(name: String, columns: Vec<String>, table: Name) -> ForeignKey {
    ForeignKey {
        name,
        columns,
        table,
        target: Vec::new(),
        on_delete: Action::NoAction,
        on_update: Action::NoAction,
        on_delete_columns: Vec::new(),
        match_full: false,
        timing: Timing::Immediate,
        not_valid: false,
        comment: None,
    }
}

/// The usual name, with a number if it is taken, as PostgreSQL does.
fn unused<'a>(usual: &str, taken: impl Iterator<Item = &'a str> + Clone) -> String {
    let mut name = usual.to_string();
    let mut n = 0;
    while taken.clone().any(|t| t == name) {
        n += 1;
        name = format!("{usual}{n}");
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    /// The example of the website.
    const SHOP: &str = "\
users
  id: int key auto
  email: str? unique
  phone: str?
  plan: free | pro | team = free
  created: time = now

orders
  id: int key auto
  user: -> users
  total: decimal(12, 2)
  tags: [str]
  created: time = now
  index: user, created
";

    /// Everything that there are words for.
    const ALL: &str = r#"drn 1

extension citext
extension vector in ext

schema app
  note: Things of the app
schema "odd one"

enum plan: a | b | now
enum app.mood: good | "so so" | bad
  note: "  How it\nis "

domain app.short: str(5)? collate C = "x"
  note: Up to five
  check other not valid: length(VALUE) > 1
  check: VALUE <> ''::text

sequence owned: int owned by items(id)
sequence app.ticket: bigint start 100 step -5 min 1 max 200 cache 3 cycle
  note: For the queue

"enum"
  "key": int
  "a b": str

items
  note: "\"Quoted\""
  unlogged
  options: autovacuum_enabled=false, fillfactor=70
  id: bigint key auto always start 10 name app.items_ids
  code: str(8) unique collate C
  other: pg.char(3)? = "abc"
  kind: old | "brand new" = "brand new"
    note: What it is
  kinds: [one | two]? = []
  mood: app.mood? = good
  plan: plan = "now"
  mail: citext
  point: ext.vector(3)?
  time: time(3) = now
  at: pg.timestamp(3) = sql now() AT TIME ZONE 'utc'::text
  wait: pg.interval(day to second(3))?
  c: pg."char"?
  plain: pg.json?
  data: json = "{}"
  token: uuid = random
  n: smallint = -5
  f: float = 1.5e-3
  yes: bool = true
  parent: -> items? on delete set null on update cascade deferred
  twice: int computed n * 2
  thrice: int virtual n * 3
  unique items_two nulls equal: code, n include f
  check: n > 0
  check items_n_check1 no inherit: n > 1
    note: Why not
  foreign items_self: n, f -> pairs on delete set null (n) match full not valid
  constraint no_overlap: EXCLUDE USING gist (span WITH &&)
  index items_gin using gin with (fastupdate=off): data class jsonb_path_ops
  index: (lower(code))
  unique index items_lower_idx1: (lower(code)) collate C desc nulls last, n nulls first include f where n > 0 AND code <> ' # '::text

logs
  partition by: RANGE (at)
  at: date
  n: int
  key deferrable: at, n

logs_2026
  partition of logs: FOR VALUES FROM ('2026-01-01') TO ('2027-01-01')

more
  inherits: items, app.base
  x: int
  check: x > 0 AND n > 0

pairs
  a: smallint
  b: float
  key pairs_key: a, b

app.base
  z: str?

app.links
  item: -> items key
  code: -> items(code)?
  again: -> app.links

view v
  options: security_barrier=true
  sql:
    SELECT id,
        code

       FROM items;

materialized view app.sums
  note: Slow
  index: n
  sql:
    SELECT 1 AS n;

procedure p()
  sql:
    CREATE PROCEDURE p() AS $$ $$

function app.f(a integer, b text)
  note: Does it
  sql:
    CREATE OR REPLACE FUNCTION app.f(a integer, b text)
     RETURNS text
    AS $function$
      -- a comment
    # no comment

      $function$

trigger t on items
  sql:
    CREATE TRIGGER t …

trigger t on app.base disabled
  sql:
    CREATE TRIGGER t …

sql policy "own on items":
  CREATE POLICY own ON items USING (true);
"#;

    fn problem(text: &str) -> String {
        let e = parse(text).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Syntax, "{e}");
        e.to_string()
    }

    #[test]
    fn reads_the_example() {
        let s = parse(SHOP).unwrap();
        let orders = s.table(&Name::public("orders")).unwrap();
        assert_eq!(orders.column("user").unwrap().ty, Type::Int);
        assert_eq!(orders.foreign_keys[0].name, "orders_user_fkey");
        assert_eq!(orders.indexes[0].name, "orders_user_created_idx");
        let users = s.table(&Name::public("users")).unwrap();
        assert_eq!(users.uniques[0].name, "users_email_key");
        assert_eq!(users.columns[3].default, Some(Value::Text("free".into())));
        assert_eq!(s.enums[0].name, Name::public("users_plan"));
        // It is printed as it was, in another order of the tables.
        let (users, orders) = SHOP.split_once("\n\n").unwrap();
        assert_eq!(print(&s), format!("drn 1\n\n{orders}\n{users}\n"));
    }

    #[test]
    fn there_and_back() {
        let s = parse(ALL).unwrap();
        let text = print(&s);
        for (a, b) in text.lines().zip(ALL.lines()) {
            assert_eq!(a, b);
        }
        assert_eq!(text, ALL);
        assert_eq!(parse(&text).unwrap(), s);
        let links = s.table(&Name::new("app", "links")).unwrap();
        assert_eq!(links.columns[1].ty, Type::VarChar(Some(8)));
        assert_eq!(links.columns[2].ty, Type::BigInt);
        assert!(s.functions[1].definition.contains("\n\n  $function$"));
    }

    #[test]
    fn spaces_and_comments() {
        let text = "\u{feff}# About\r\n\r\nusers  # people\r\n\r\n    # the id\r\n    id:int   key # first\r\n      note:  An  id \r\n    tags : [ str ] ? = [ ]\r\n";
        let s = parse(text).unwrap();
        let t = &s.tables[0];
        assert!(t.is_key("id"));
        assert_eq!(t.columns[0].comment.as_deref(), Some("An  id"));
        assert_eq!(t.columns[1].default, Some(Value::EmptyList));
        assert_eq!(parse("").unwrap(), Schema::default());
        assert_eq!(parse("drn 1").unwrap(), Schema::default());
    }

    #[test]
    fn says_where() {
        for (text, message) in [
            ("users\n  id int", "line 2, column 6: expected :, not int"),
            (
                "users\n  id: int foo",
                "line 2, column 11: expected the end of the line, not foo",
            ),
            (
                "users\n  größe: int(3)",
                "line 2, column 10: int cannot have that in brackets",
            ),
            (
                "users\n  a: strr",
                "line 2, column 6: there is no type strr",
            ),
            (
                "users\n  a: int\n   b: int",
                "line 3, column 4: expected note, not b:",
            ),
            (
                "users\n    a: int\n  b: int",
                "line 3, column 3: this line is not below the one before it",
            ),
            (
                "users\n\ta: int",
                "line 2, column 2: only spaces can stand before a line, no tabs",
            ),
            ("  users", "line 1, column 3: this line belongs to nothing"),
            (
                "users\n  a: int\n  a: int",
                "line 3, column 3: users has a column a already",
            ),
            (
                "users\nusers",
                "line 2, column 1: table, view or sequence users is already in line 1",
            ),
            (
                "id: int",
                "line 1, column 3: only names of tables stand on the left",
            ),
            ("a\n  b: -> c", "line 2, column 6: there is no table c"),
            (
                "a\n  b: -> c\nc\n  d: int",
                "line 2, column 6: c has no key",
            ),
            (
                "a\n  b: -> c(x)\nc\n  d: int key",
                "line 2, column 6: c has no column x",
            ),
            (
                "a\n  b: -> a(b)",
                "line 2, column 6: these references lead in a circle",
            ),
            (
                "a\n  b: int\n  index: c",
                "line 3, column 3: a has no column c",
            ),
            (
                "a\n  b: int key\n  c: int key",
                "line 3, column 10: a has a key already",
            ),
            (
                "a\n  b: str = \"x",
                "line 2, column 12: this text has no closing \"",
            ),
            ("a\n  b: str = \"\\x\"", "line 2, column 13: only"),
            ("a\n  b: str = null", "line 2, column 12: without a default"),
            ("a\n  b: str = sql", "line 2, column 15: expected SQL"),
            ("a\n  b: x | x", "line 2, column 10: x is there twice"),
            (
                "a\n  b: int = 1 auto",
                "line 2, column 3: a column has a default, or counts",
            ),
            (
                "a\n  b: [str] was c",
                "line 2, column 12: was belongs to migrations",
            ),
            (
                "a\n  b: int\n    up: b = 1",
                "line 3, column 5: up belongs to migrations",
            ),
            (
                "a\n  drop: b",
                "line 2, column 3: drop belongs to migrations",
            ),
            (
                "migration: 0001 emails",
                "line 1, column 1: migration belongs to migrations",
            ),
            (
                "a\n  index: (lower(b)",
                "line 2, column 10: this bracket is never closed",
            ),
            (
                "view v\n  sql:\na",
                "line 2, column 7: expected SQL in the lines below",
            ),
            (
                "view v\n  sql:\n      SELECT 1\n    FROM a",
                "line 4, column 5: this line is further",
            ),
            (
                "function f()",
                "line 1, column 13: expected sql: in the lines below",
            ),
            ("a\ndrn 1", "line 2, column 1: the version can only be"),
        ] {
            let found = problem(text);
            assert!(
                found.starts_with(message),
                "{text:?}\n  {found}\n  {message}"
            );
        }
        let e = parse("drn 2\nwhat ever").unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Incompatible);
    }

    #[test]
    fn survives_anything() {
        // No panics, wherever a file is cut or damaged.
        for (at, _) in ALL.char_indices() {
            let _ = parse(&ALL[..at]);
            let _ = parse(&format!(
                "{}{}",
                &ALL[..at],
                ALL[at..].replacen([' ', ':'], "", 1)
            ));
        }
    }
}
