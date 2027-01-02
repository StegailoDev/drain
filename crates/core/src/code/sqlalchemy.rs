//! Models for SQLAlchemy 2, in Python.

use super::names::{Taken, pascal, snake};
use super::{Fields, Types, forget_storage, remark, string};
use crate::schema::sql::{index_part, type_sql, value_sql};
use crate::schema::*;
use std::collections::BTreeSet;
use std::fmt::Write;

/// What SQLAlchemy can say.
pub fn fit(mut schema: Schema) -> Schema {
    let whole = schema.clone();
    schema.domains.clear();
    schema.schemas.iter_mut().for_each(|s| s.comment = None);
    schema.enums.iter_mut().for_each(|e| e.comment = None);
    let mut sequences = Vec::new();
    for sequence in &mut schema.sequences {
        sequence.owned_by = None;
        sequence.comment = None;
    }
    for table in &mut schema.tables {
        let (unlogged, options, by) = (
            table.unlogged,
            table.options.clone(),
            table.partition_by.take(),
        );
        forget_storage(table);
        (table.unlogged, table.options, table.partition_by) = (unlogged, options, by);
        let key = table.primary_key.clone();
        whole.unfold(table);
        for column in &mut table.columns {
            if !collated(column) {
                column.collation = None;
            }
            let Some(auto) = &mut column.auto else {
                continue;
            };
            if auto.kind != AutoKind::Serial {
                // Its sequence cannot have a name.
                let options = auto.options.clone();
                *auto = Auto::usual(auto.kind, &table.name, &column.name);
                auto.options = options;
            } else if key
                .as_ref()
                .is_some_and(|k| k.columns == [column.name.clone()])
            {
                *auto = Auto::usual(AutoKind::Serial, &table.name, &column.name);
            } else {
                // Only keys count by themselves.
                let sequence = auto.sequence.clone();
                column.default = Some(Value::Sql(format!(
                    "nextval({}::regclass)",
                    text::literal(&text::type_name(&Type::named(sequence.clone())))
                )));
                sequences.push(Sequence {
                    name: sequence,
                    ty: column.ty.clone(),
                    options: auto.options.clone(),
                    owned_by: None,
                    comment: None,
                });
                column.auto = None;
            }
        }
        for check in &mut table.checks {
            check.no_inherit = false;
            check.not_valid = false;
        }
        table
            .foreign_keys
            .iter_mut()
            .for_each(|k| k.not_valid = false);
        table.indexes.iter_mut().for_each(|i| i.comment = None);
    }
    schema.sequences.extend(sequences);
    schema.sort();
    schema
}

/// Whether the type takes a collation, and the collation has a name without a schema.
fn collated(c: &Column) -> bool {
    let text = matches!(c.ty, Type::Text | Type::VarChar(_) | Type::Char(_));
    text && c
        .collation
        .as_ref()
        .is_some_and(|c| c.schema == "pg_catalog")
}

struct Printer<'a> {
    schema: &'a Schema,
    types: Types,
    /// From `sqlalchemy`, and from its part for PostgreSQL.
    used: BTreeSet<&'static str>,
    dialect: bool,
    modules: BTreeSet<&'static str>,
    any: bool,
    native: bool,
}

const WORDS: &str = "False None True and as assert async await break class continue def del elif \
    else except finally for from global if import in is lambda nonlocal not or pass raise return \
    try while with yield";

/// What a class for a table has already.
const ATTRIBUTES: &str =
    "metadata registry datetime decimal enum uuid pg text int str bool float bytes list";

const CLASSES: &str = "Any ARRAY Base BigInteger Boolean CheckConstraint Column Computed Date DateTime \
    DeclarativeBase Double Enum ForeignKeyConstraint Identity Index Integer LargeBinary Mapped Native \
    Numeric PrimaryKeyConstraint REAL Sequence SmallInteger String Table Text Time UniqueConstraint \
    UserDefinedType Uuid CHAR";

pub fn print(schema: &Schema, whole: &Schema) -> String {
    let mut taken = Taken::new(WORDS);
    for word in CLASSES.split_whitespace() {
        taken.take([word.to_string()]);
    }
    let mut p = Printer {
        schema,
        types: Types::new(schema, pascal, &mut taken),
        used: BTreeSet::new(),
        dialect: false,
        modules: BTreeSet::new(),
        any: false,
        native: false,
    };
    let mut out = String::new();
    for e in &schema.enums {
        p.modules.insert("enum");
        let _ = writeln!(out, "class {}(enum.Enum):", p.types.get(&e.name));
        let comment = whole.find_enum(&e.name).and_then(|e| e.comment.clone());
        remark(&mut out, &comment, "    #");
        for (value, name) in e.values.iter().zip(members(e)) {
            let _ = writeln!(out, "    {name} = {}", string(value));
        }
        if e.values.is_empty() {
            out += "    pass\n";
        }
        out += "\n\n";
    }
    for s in &schema.sequences {
        p.used.insert("Sequence");
        let _ = write!(
            out,
            "Sequence({}, metadata=Base.metadata",
            string(&s.name.name)
        );
        if !s.name.is_public() {
            let _ = write!(out, ", schema={}", string(&s.name.schema));
        }
        if s.ty != Type::BigInt {
            let ty = p.ty(&s.ty);
            let _ = write!(out, ", data_type={ty}");
        }
        let _ = writeln!(out, "{})", options(&s.options, ", "));
    }
    if !schema.sequences.is_empty() {
        out += "\n\n";
    }
    for t in &schema.tables {
        let whole = whole.table(&t.name).unwrap_or(t);
        match t.primary_key {
            Some(_) => p.model(&mut out, t, whole),
            None => p.core(&mut out, t),
        }
        out += "\n\n";
    }

    let mut head = String::new();
    for module in &p.modules {
        let _ = writeln!(head, "import {module}");
    }
    if p.any {
        head += "from typing import Any\n";
    }
    if !head.is_empty() {
        head.push('\n');
    }
    if !p.used.is_empty() {
        let names: Vec<&str> = p.used.iter().copied().collect();
        let _ = writeln!(
            head,
            "from sqlalchemy import (\n    {},\n)",
            names.join(",\n    ")
        );
    }
    if p.dialect {
        head += "from sqlalchemy.dialects import postgresql as pg\n";
    }
    let mapped = schema.tables.iter().any(|t| t.primary_key.is_some());
    head += match mapped {
        true => "from sqlalchemy.orm import DeclarativeBase, Mapped, mapped_column\n",
        false => "from sqlalchemy.orm import DeclarativeBase\n",
    };
    if p.native {
        head += "from sqlalchemy.types import UserDefinedType\n";
    }
    head += "\n\nclass Base(DeclarativeBase):\n    pass\n\n\n";
    if p.native {
        head += "class Native(UserDefinedType[Any]):\n    \
            \"\"\"A type that SQLAlchemy has no class for.\"\"\"\n\n    \
            cache_ok = True\n\n    \
            def __init__(self, name: str) -> None:\n        \
            self.name = name\n\n    \
            def get_col_spec(self, **kw: Any) -> str:\n        \
            return self.name\n\n\n";
    }
    format!("{head}{}\n", out.trim_end())
}

/// `SO_SO = "so so"`
fn members(e: &Enum) -> Vec<String> {
    let mut taken = Taken::new("None mro name value");
    let name = |v: &String| {
        let name = snake(v).to_uppercase();
        taken.take([name.clone(), format!("{name}_")])
    };
    e.values.iter().map(name).collect()
}

fn options(o: &SequenceOptions, before: &str) -> String {
    let mut all = Vec::new();
    for (word, value) in [
        ("start", o.start),
        ("increment", o.step),
        ("minvalue", o.min),
        ("maxvalue", o.max),
        ("cache", o.cache),
    ] {
        all.extend(value.map(|n| format!("{word}={n}")));
    }
    if o.cycle {
        all.push("cycle=True".into());
    }
    if all.is_empty() {
        String::new()
    } else {
        format!("{before}{}", all.join(", "))
    }
}

/// SQL in a string, where a colon before a word would be a parameter.
pub(super) fn sql(sql: &str) -> String {
    let mut out = String::new();
    let mut before = ' ';
    let mut chars = sql.chars().peekable();
    while let Some(c) = chars.next() {
        let word = chars
            .peek()
            .is_some_and(|n| n.is_alphanumeric() || *n == '_');
        if c == ':' && before != ':' && word {
            out.push('\\');
        }
        out.push(c);
        before = c;
    }
    string(&out)
}

impl Printer<'_> {
    fn call(&mut self, name: &'static str, inner: &str) -> String {
        self.used.insert(name);
        if inner.is_empty() {
            name.into()
        } else {
            format!("{name}({inner})")
        }
    }

    fn pg(&mut self, rest: &str) -> String {
        self.dialect = true;
        format!("pg.{rest}")
    }

    fn sql(&mut self, text: &str) -> String {
        self.call("text", &sql(text))
    }

    fn model(&mut self, out: &mut String, t: &Table, whole: &Table) {
        let fields = Fields::new(t, snake, &mut Taken::new(&format!("{WORDS} {ATTRIBUTES}")));
        let _ = writeln!(out, "class {}(Base):", self.types.get(&t.name));
        let _ = writeln!(out, "    __tablename__ = {}", string(&t.name.name));
        let (args, options) = (self.constraints(t, false), self.table_options(t));
        if !args.is_empty() || !options.is_empty() {
            *out += "    __table_args__ = (\n";
            for arg in args {
                let _ = writeln!(out, "        {arg},");
            }
            if !options.is_empty() {
                let all = options.iter().map(|(k, v)| format!("\"{k}\": {v}"));
                let _ = writeln!(out, "        {{{}}},", all.collect::<Vec<_>>().join(", "));
            }
            *out += "    )\n";
        }
        out.push('\n');
        for c in &t.columns {
            remark(
                out,
                &whole.column(&c.name).and_then(|c| c.comment.clone()),
                "    #",
            );
            let field = fields.get(&c.name);
            let python = self.python(&c.ty);
            let python = if c.nullable {
                format!("{python} | None")
            } else {
                python
            };
            let args = self.column(t, c, field != c.name);
            let _ = writeln!(out, "    {field}: Mapped[{python}] = mapped_column({args})");
        }
    }

    /// A table without a key is none that objects can be made of.
    fn core(&mut self, out: &mut String, t: &Table) {
        self.used.insert("Table");
        let name = self.types.get(&t.name).to_string();
        let _ = writeln!(out, "# It has no key, so it is no class.");
        let _ = writeln!(
            out,
            "{name} = Table(\n    {},\n    Base.metadata,",
            string(&t.name.name)
        );
        for c in &t.columns {
            self.used.insert("Column");
            let args = self.column(t, c, true);
            let _ = writeln!(out, "    Column({args}),");
        }
        for arg in self.constraints(t, true) {
            let _ = writeln!(out, "    {arg},");
        }
        for (key, value) in self.table_options(t) {
            let _ = writeln!(out, "    {key}={value},");
        }
        *out += ")\n";
    }

    fn table_options(&mut self, t: &Table) -> Vec<(&'static str, String)> {
        let mut all = Vec::new();
        if !t.name.is_public() {
            all.push(("schema", string(&t.name.schema)));
        }
        if t.unlogged {
            all.push(("prefixes", "[\"UNLOGGED\"]".into()));
        }
        if let Some(by) = &t.partition_by {
            all.push(("postgresql_partition_by", string(by)));
        }
        if !t.options.is_empty() {
            all.push(("postgresql_with", pairs(&t.options)));
        }
        if let Some(comment) = &t.comment {
            all.push(("comment", string(comment)));
        }
        all
    }

    fn column(&mut self, t: &Table, c: &Column, named: bool) -> String {
        let mut args = Vec::new();
        if named {
            args.push(string(&c.name));
        }
        args.push(match &c.collation {
            Some(collation) => {
                let class = if matches!(c.ty, Type::Char(_)) {
                    "CHAR"
                } else if c.ty == Type::Text {
                    "Text"
                } else {
                    "String"
                };
                let length = match c.ty {
                    Type::VarChar(Some(n)) | Type::Char(Some(n)) => format!("{n}, "),
                    _ => String::new(),
                };
                self.call(
                    class,
                    &format!("{length}collation={}", string(&collation.name)),
                )
            }
            None => self.ty(&c.ty),
        });
        let key = t
            .primary_key
            .as_ref()
            .is_some_and(|k| k.columns.contains(&c.name));
        if let Some(auto) = &c.auto
            && auto.kind != AutoKind::Serial
        {
            let always = if auto.kind == AutoKind::Always {
                "always=True"
            } else {
                ""
            };
            let rest = options(&auto.options, if always.is_empty() { "" } else { ", " });
            self.used.insert("Identity");
            args.push(format!("Identity({always}{rest})"));
        }
        if let Some(computed) = &c.computed {
            let stored = if computed.stored { "True" } else { "False" };
            args.push(self.call(
                "Computed",
                &format!("{}, persisted={stored}", sql(&computed.expression)),
            ));
        }
        if key {
            args.push("primary_key=True".into());
            if c.auto.is_none() && c.ty.is_integer() {
                args.push("autoincrement=False".into());
            }
        } else if !named
            || matches!(c.ty, Type::Native { .. } | Type::Named { .. })
            || t.primary_key.is_none()
        {
            // The annotation says it too, but not for all types.
            if t.primary_key.is_none() || self.python(&c.ty) == "Any" {
                args.push(format!(
                    "nullable={}",
                    if c.nullable { "True" } else { "False" }
                ));
            }
        }
        if let Some(value) = &c.default {
            args.push(format!("server_default={}", self.default(value)));
        }
        if let Some(comment) = &c.comment {
            args.push(format!("comment={}", string(comment)));
        }
        args.join(", ")
    }

    fn default(&mut self, value: &Value) -> String {
        match value {
            Value::Text(text) => string(text),
            Value::EmptyList => "\"{}\"".into(),
            Value::Sql(sql) => self.sql(&format!("({sql})")),
            other => self.sql(&value_sql(other)),
        }
    }

    fn ty(&mut self, ty: &Type) -> String {
        let length = |n: &Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
        let time = |precision: &Option<u32>, zone: bool| {
            let precision = precision.map(|p| format!("precision={p}"));
            let zone = zone.then(|| "timezone=True".to_string());
            zone.into_iter()
                .chain(precision)
                .collect::<Vec<_>>()
                .join(", ")
        };
        match ty {
            Type::List(of) => {
                let of = self.ty(of);
                self.pg(&format!("ARRAY({of})"))
            }
            Type::Bool => self.call("Boolean", ""),
            Type::SmallInt => self.call("SmallInteger", ""),
            Type::Int => self.call("Integer", ""),
            Type::BigInt => self.call("BigInteger", ""),
            Type::Real => self.call("REAL", ""),
            Type::Double => self.call("Double", ""),
            Type::Decimal(None) => self.call("Numeric", ""),
            Type::Decimal(Some((p, s))) => self.call("Numeric", &format!("{p}, {s}")),
            Type::Text => self.call("Text", ""),
            Type::VarChar(n) => self.call("String", &length(n)),
            Type::Char(Some(n)) => self.call("CHAR", &n.to_string()),
            Type::Bytes => self.call("LargeBinary", ""),
            Type::Uuid => self.call("Uuid", ""),
            Type::Json => self.pg("JSON"),
            Type::Jsonb => self.pg("JSONB"),
            Type::Date => self.call("Date", ""),
            Type::Time { precision, zone } => match time(precision, *zone) {
                args if args.is_empty() => self.call("Time", ""),
                args => self.pg(&format!("TIME({args})")),
            },
            Type::Timestamp {
                precision: None,
                zone,
            } => self.call("DateTime", &time(&None, *zone)),
            Type::Timestamp { precision, zone } => {
                self.pg(&format!("TIMESTAMP({})", time(precision, *zone)))
            }
            Type::Native { name, args } => {
                let args = args.as_deref().unwrap_or_default();
                let number = args.is_empty() || args.parse::<u32>().is_ok();
                const PLAIN: &[&str] = &[
                    "cidr",
                    "inet",
                    "macaddr",
                    "macaddr8",
                    "money",
                    "oid",
                    "tsvector",
                    "tsquery",
                    "int4range",
                    "int8range",
                    "numrange",
                    "daterange",
                    "tsrange",
                    "tstzrange",
                    "int4multirange",
                    "int8multirange",
                    "nummultirange",
                    "datemultirange",
                    "tsmultirange",
                    "tstzmultirange",
                ];
                match name.as_str() {
                    "interval" if args.is_empty() => self.pg("INTERVAL"),
                    "bit" if number => self.pg(&format!("BIT({args})")),
                    "varbit" if number && !args.is_empty() => {
                        self.pg(&format!("BIT({args}, varying=True)"))
                    }
                    "varbit" if args.is_empty() => self.pg("BIT(varying=True)"),
                    name if PLAIN.contains(&name) && args.is_empty() => {
                        self.pg(&name.to_uppercase())
                    }
                    _ => self.native(ty),
                }
            }
            Type::Named { name, .. } if self.schema.find_enum(name).is_some() => {
                let class = self.types.get(name).to_string();
                let schema = if name.is_public() {
                    String::new()
                } else {
                    format!(", schema={}", string(&name.schema))
                };
                let inner = format!(
                    "{class}, name={}{schema}, values_callable=lambda e: [m.value for m in e]",
                    string(&name.name)
                );
                self.call("Enum", &inner)
            }
            Type::Named { name, args: None } if name.is_public() && name.name == "citext" => {
                self.pg("CITEXT")
            }
            _ => self.native(ty),
        }
    }

    fn native(&mut self, ty: &Type) -> String {
        (self.native, self.any) = (true, true);
        format!("Native({})", string(&type_sql(ty)))
    }

    fn python(&mut self, ty: &Type) -> String {
        let mut of = |module: &'static str, name: &str| {
            self.modules.insert(module);
            format!("{module}.{name}")
        };
        match ty {
            Type::List(of) => format!("list[{}]", self.python(of)),
            Type::Bool => "bool".into(),
            Type::SmallInt | Type::Int | Type::BigInt => "int".into(),
            Type::Real | Type::Double => "float".into(),
            Type::Decimal(_) => of("decimal", "Decimal"),
            Type::Text | Type::VarChar(_) | Type::Char(_) => "str".into(),
            Type::Bytes => "bytes".into(),
            Type::Uuid => of("uuid", "UUID"),
            Type::Date => of("datetime", "date"),
            Type::Time { .. } => of("datetime", "time"),
            Type::Timestamp { .. } => of("datetime", "datetime"),
            Type::Native { name, .. } => match name.as_str() {
                "interval" => of("datetime", "timedelta"),
                "money" | "tsvector" | "tsquery" | "xml" => "str".into(),
                "oid" => "int".into(),
                _ => {
                    self.any = true;
                    "Any".into()
                }
            },
            Type::Named { name, .. } if self.schema.find_enum(name).is_some() => {
                self.types.get(name).into()
            }
            Type::Named { name, .. } if name.name == "citext" => "str".into(),
            _ => {
                self.any = true;
                "Any".into()
            }
        }
    }

    fn constraints(&mut self, t: &Table, core: bool) -> Vec<String> {
        let mut all = Vec::new();
        let list = |names: &[String]| {
            names
                .iter()
                .map(|n| string(n))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let end = |name: &str, timing: Timing, comment: &Option<String>| {
            let mut out = format!(", name={}", string(name));
            out += match timing {
                Timing::Immediate => "",
                Timing::Deferrable => ", deferrable=True",
                Timing::Deferred => ", deferrable=True, initially=\"DEFERRED\"",
            };
            if let Some(comment) = comment {
                let _ = write!(out, ", comment={}", string(comment));
            }
            out
        };
        if let Some(key) = &t.primary_key {
            let order = t
                .columns
                .iter()
                .filter(|c| key.columns.contains(&c.name))
                .map(|c| &c.name);
            let usual = key.name == default_name(&t.name.name, &[] as &[&str], "pkey")
                && order.eq(&key.columns)
                && key.include.is_empty()
                && key.timing == Timing::Immediate
                && key.comment.is_none();
            if !usual {
                let mut inner = list(&key.columns) + &end(&key.name, key.timing, &key.comment);
                if !key.include.is_empty() {
                    let _ = write!(inner, ", postgresql_include=[{}]", list(&key.include));
                }
                all.push(self.call("PrimaryKeyConstraint", &inner));
            }
        }
        for key in &t.uniques {
            let mut inner = list(&key.columns) + &end(&key.name, key.timing, &key.comment);
            if !key.include.is_empty() {
                let _ = write!(inner, ", postgresql_include=[{}]", list(&key.include));
            }
            if key.nulls_equal {
                inner += ", postgresql_nulls_not_distinct=True";
            }
            all.push(self.call("UniqueConstraint", &inner));
        }
        for check in &t.checks {
            let inner =
                sql(&check.expression) + &end(&check.name, Timing::Immediate, &check.comment);
            all.push(self.call("CheckConstraint", &inner));
        }
        for key in &t.foreign_keys {
            let table = match key.table.is_public() {
                true => key.table.name.clone(),
                false => format!("{}.{}", key.table.schema, key.table.name),
            };
            let theirs: Vec<String> = key.target.iter().map(|c| format!("{table}.{c}")).collect();
            let mut inner = format!("[{}], [{}]", list(&key.columns), list(&theirs));
            inner += &end(&key.name, key.timing, &key.comment);
            for (word, action) in [("ondelete", key.on_delete), ("onupdate", key.on_update)] {
                if action != Action::NoAction {
                    let mut action = action.as_str().to_uppercase();
                    if word == "ondelete" && !key.on_delete_columns.is_empty() {
                        let columns: Vec<String> = key
                            .on_delete_columns
                            .iter()
                            .map(|c| text::quote(c))
                            .collect();
                        let _ = write!(action, " ({})", columns.join(", "));
                    }
                    let _ = write!(inner, ", {word}={}", string(&action));
                }
            }
            if key.match_full {
                inner += ", match=\"FULL\"";
            }
            all.push(self.call("ForeignKeyConstraint", &inner));
        }
        for index in &t.indexes {
            all.push(self.index(index));
        }
        let _ = core;
        all
    }

    fn index(&mut self, index: &Index) -> String {
        let parts: Vec<String> = index
            .parts
            .iter()
            .map(|p| match &p.of {
                IndexOf::Column(name) if index_part(p) == text::quote(name) => string(name),
                _ => self.sql(&index_part(p)),
            })
            .collect();
        let mut inner = format!("{}, {}", string(&index.name), parts.join(", "));
        if index.unique {
            inner += ", unique=True";
        }
        if index.method != "btree" {
            let _ = write!(inner, ", postgresql_using={}", string(&index.method));
        }
        if !index.include.is_empty() {
            let all: Vec<String> = index.include.iter().map(|n| string(n)).collect();
            let _ = write!(inner, ", postgresql_include=[{}]", all.join(", "));
        }
        if index.nulls_equal {
            inner += ", postgresql_nulls_not_distinct=True";
        }
        if !index.options.is_empty() {
            let _ = write!(inner, ", postgresql_with={}", pairs(&index.options));
        }
        if let Some(predicate) = &index.predicate {
            let _ = write!(inner, ", postgresql_where={}", self.sql(predicate));
        }
        self.call("Index", &inner)
    }
}

/// `fillfactor=70` as a dictionary.
fn pairs(options: &[String]) -> String {
    let pair = |o: &String| {
        let (name, value) = o.split_once('=').unwrap_or((o, "true"));
        format!("{}: {}", string(name), string(value))
    };
    format!(
        "{{{}}}",
        options.iter().map(pair).collect::<Vec<_>>().join(", ")
    )
}
