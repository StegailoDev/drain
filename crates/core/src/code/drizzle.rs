//! Tables for Drizzle, in TypeScript.

use super::names::{Taken, camel, pascal};
use super::{Fields, Limit, Types, forget_comments, forget_storage, list_items, remark, string};
use crate::schema::sql::{index_part, type_sql, value_sql};
use crate::schema::*;
use std::collections::BTreeSet;
use std::fmt::Write;

/// What Drizzle can say.
pub fn fit(mut schema: Schema, notes: &mut Vec<Limit>) -> Schema {
    forget_comments(&mut schema, false);
    let whole = schema.clone();
    schema.domains.clear();
    for sequence in &mut schema.sequences {
        sequence.owned_by = None;
        sequence.ty = Type::BigInt;
    }
    for table in &mut schema.tables {
        forget_storage(table);
        whole.unfold(table);
        for column in &mut table.columns {
            column.collation = None;
            if let Type::Named { name, .. } = column.ty.element()
                && !name.is_public()
                && whole.find_enum(name).is_none()
            {
                notes.push(Limit {
                    kind: "column".into(),
                    table: Some(table.name.to_string()),
                    name: column.name.clone(),
                    message: "has a type whose name drizzle-kit quotes in a wrong way".into(),
                });
            }
            if let Some(computed) = &mut column.computed {
                computed.stored = true;
            }
            if let Some(auto) = &mut column.auto
                && auto.kind == AutoKind::Serial
            {
                *auto = Auto::usual(AutoKind::Serial, &table.name, &column.name);
            }
        }
        // drizzle-kit cuts its own notes there.
        let whole = |name: &String| !name.contains(';');
        table.uniques.retain(|k| whole(&k.name));
        table
            .checks
            .retain(|c| whole(&c.name) && whole(&c.expression));
        table.foreign_keys.retain(|k| whole(&k.name));
        table.indexes.retain(|i| {
            whole(&i.name)
                && i.predicate.iter().all(whole)
                && i.parts.iter().all(|p| whole(&index_part(p)))
        });
        if let Some(key) = &mut table.primary_key {
            key.include.clear();
            key.timing = Timing::Immediate;
        }
        for key in &mut table.uniques {
            key.include.clear();
            key.timing = Timing::Immediate;
        }
        for check in &mut table.checks {
            check.no_inherit = false;
            check.not_valid = false;
        }
        for key in &mut table.foreign_keys {
            key.timing = Timing::Immediate;
            key.match_full = false;
            key.not_valid = false;
            key.on_delete_columns.clear();
        }
        for index in &mut table.indexes {
            index.include.clear();
            index.nulls_equal = false;
        }
    }
    schema
}

struct Printer<'a> {
    schema: &'a Schema,
    /// The constants of tables and enums.
    consts: Types,
    schemas: Vec<(String, String)>,
    /// From `drizzle-orm/pg-core`.
    used: BTreeSet<&'static str>,
    sql: bool,
    native: bool,
}

/// Everything that is called in the code, and so is no name for a table.
const WORDS: &str = "sql native bigint bigserial boolean char check cidr customType date \
    doublePrecision foreignKey index inet integer interval json jsonb macaddr macaddr8 numeric \
    pgEnum pgSchema pgSequence pgTable primaryKey real serial smallint smallserial text time \
    timestamp unique uniqueIndex uuid varchar \
    break case catch class const continue debugger default delete do else enum export extends \
    false finally for function if import in instanceof new null return super switch this throw \
    true try typeof var void while with yield let static await async implements interface \
    package private protected public undefined eval arguments";

pub fn print(schema: &Schema, whole: &Schema) -> String {
    let mut taken = Taken::new(WORDS);
    // Only those that something is in.
    let mut schemas: Vec<(String, String)> = Vec::new();
    for space in schema.schemas.iter().filter(|s| s.name != "public") {
        let name = camel(&space.name);
        let name = taken.take([name.clone(), format!("{name}Schema")]);
        schemas.push((space.name.clone(), name));
    }
    let tables = schema.tables.iter().map(|t| (&t.name, t.name.name.clone()));
    let enums = schema.enums.iter().map(|e| (&e.name, e.name.name.clone()));
    let mut p = Printer {
        schema,
        consts: Types::of(tables.chain(enums), camel, &mut taken),
        schemas,
        used: BTreeSet::new(),
        sql: false,
        native: false,
    };
    let types = Types::new(
        schema,
        pascal,
        &mut Taken::new("String Number Boolean Date Uint8Array Array Record Object"),
    );

    let mut out = String::new();
    for (name, constant) in &p.schemas {
        p.used.insert("pgSchema");
        let _ = writeln!(out, "export const {constant} = pgSchema({});", string(name));
    }
    if !p.schemas.is_empty() {
        out.push('\n');
    }
    for e in &schema.enums {
        let values: Vec<String> = e.values.iter().map(|v| string(v)).collect();
        let make = p.make(&e.name, "pgEnum", "enum");
        let comment = whole.find_enum(&e.name).and_then(|e| e.comment.clone());
        remark(&mut out, &comment, "//");
        let constant = p.consts.get(&e.name);
        let _ = writeln!(
            out,
            "export const {constant} = {make}{}, [{}]);",
            string(&e.name.name),
            values.join(", ")
        );
        let _ = writeln!(
            out,
            "export type {} = (typeof {constant}.enumValues)[number];\n",
            types.get(&e.name)
        );
    }
    for s in &schema.sequences {
        let constant = taken.take([
            camel(&s.name.name),
            camel(&format!("{}_sequence", s.name.name)),
        ]);
        let make = p.make(&s.name, "pgSequence", "sequence");
        let _ = writeln!(
            out,
            "export const {constant} = {make}{}{});\n",
            string(&s.name.name),
            options(&s.options, None)
        );
    }
    for table in &schema.tables {
        p.table(&mut out, table, whole.table(&table.name).unwrap_or(table));
        let (constant, one) = (p.consts.get(&table.name), types.get(&table.name));
        let _ = writeln!(out, "export type {one} = typeof {constant}.$inferSelect;");
        let _ = writeln!(
            out,
            "export type New{one} = typeof {constant}.$inferInsert;\n"
        );
    }

    let mut head = String::new();
    if p.sql {
        head += "import { sql } from \"drizzle-orm\";\n";
    }
    if p.native {
        p.used.insert("customType");
    }
    if !p.used.is_empty() {
        let names: Vec<&str> = p.used.iter().copied().collect();
        let _ = writeln!(
            head,
            "import {{\n  {},\n}} from \"drizzle-orm/pg-core\";",
            names.join(",\n  ")
        );
    }
    if p.native {
        head += "\n// Types that Drizzle has no function for.\n\
            const native = <T>(name: string, type: string) =>\n  \
            customType<{ data: T }>({ dataType: () => type })(name);\n";
    }
    format!("{head}\n{}\n", out.trim_end())
}

/// SQL as a template. Nothing in it is a parameter.
fn template(sql: &str) -> String {
    let sql = sql
        .replace('\\', "\\\\")
        .replace('`', "\\`")
        .replace("${", "\\${")
        // Which a template would take for the end of a line.
        .replace('\r', "\\r");
    format!("sql`{sql}`")
}

/// The options of a sequence or an identity, as a second argument.
fn options(o: &SequenceOptions, name: Option<&str>) -> String {
    let mut all = Vec::new();
    if let Some(name) = name {
        all.push(format!("name: {}", string(name)));
    }
    for (word, value) in [
        ("startWith", o.start),
        ("increment", o.step),
        ("minValue", o.min),
        ("maxValue", o.max),
        ("cache", o.cache),
    ] {
        if let Some(n) = value {
            // Numbers of JavaScript are exact up to here.
            let exact = n.unsigned_abs() < 1 << 53;
            all.push(if exact {
                format!("{word}: {n}")
            } else {
                format!("{word}: \"{n}\"")
            });
        }
    }
    if o.cycle {
        all.push("cycle: true".into());
    }
    match (all.is_empty(), name) {
        (true, _) => String::new(),
        (_, Some(_)) => format!("{{ {} }}", all.join(", ")),
        _ => format!(", {{ {} }}", all.join(", ")),
    }
}

impl Printer<'_> {
    /// `pgTable(` or `app.table(`
    fn make(&mut self, name: &Name, public: &'static str, other: &str) -> String {
        match self
            .schemas
            .iter()
            .find(|(schema, _)| *schema == name.schema)
        {
            Some((_, constant)) => format!("{constant}.{other}("),
            None => {
                self.used.insert(public);
                format!("{public}(")
            }
        }
    }

    fn template(&mut self, sql: &str) -> String {
        self.sql = true;
        template(sql)
    }

    fn table(&mut self, out: &mut String, t: &Table, whole: &Table) {
        let fields = Fields::new(t, camel, &mut Taken::default());
        remark(out, &whole.comment, "//");
        let make = self.make(&t.name, "pgTable", "table");
        let constant = self.consts.get(&t.name).to_string();
        let _ = write!(
            out,
            "export const {constant} = {make}{}, {{",
            string(&t.name.name)
        );
        for c in &t.columns {
            out.push('\n');
            remark(
                out,
                &whole.column(&c.name).and_then(|c| c.comment.clone()),
                "  //",
            );
            let column = self.column(t, c);
            let _ = write!(out, "  {}: {column},", fields.get(&c.name));
        }
        *out += if t.columns.is_empty() { "}" } else { "\n}" };
        let extras = self.extras(t, &fields);
        if !extras.is_empty() {
            // Without the type, tables that need each other have none for TypeScript.
            self.used.insert("type PgTableExtraConfigValue");
            *out += ", (t): PgTableExtraConfigValue[] => [";
            for extra in extras {
                let _ = write!(out, "\n  {extra},");
            }
            *out += "\n]";
        }
        *out += ");\n\n";
    }

    fn column(&mut self, t: &Table, c: &Column) -> String {
        let serial = c.auto.as_ref().filter(|a| a.kind == AutoKind::Serial);
        let mut out = match (serial, &c.ty) {
            (Some(_), Type::SmallInt) => self.call("smallserial", &c.name, ""),
            (Some(_), Type::Int) => self.call("serial", &c.name, ""),
            (Some(_), _) => self.call("bigserial", &c.name, "{ mode: \"bigint\" }"),
            _ => self.ty(&c.name, &c.ty),
        };
        if let Some(auto) = &c.auto
            && auto.kind != AutoKind::Serial
        {
            let usual = default_name(&t.name.name, &[&c.name], "seq");
            let name = (auto.sequence.name != usual).then_some(auto.sequence.name.as_str());
            let words = options(&auto.options, name);
            out += match auto.kind {
                AutoKind::Always => ".generatedAlwaysAsIdentity(",
                _ => ".generatedByDefaultAsIdentity(",
            };
            out += words.trim_start_matches(", ");
            out.push(')');
        }
        if t.primary_key
            .as_ref()
            .is_some_and(|k| one_usual(t, k, "pkey") && k.columns[0] == c.name)
        {
            out += ".primaryKey()";
        } else if !c.nullable && serial.is_none() {
            out += ".notNull()";
        }
        if let Some(value) = &c.default {
            out += &self.default(&c.ty, value);
        }
        if let Some(computed) = &c.computed {
            let _ = write!(
                out,
                ".generatedAlwaysAs({})",
                self.template(&computed.expression)
            );
        }
        out
    }

    fn call(&mut self, function: &'static str, name: &str, options: &str) -> String {
        self.used.insert(function);
        match options {
            "" => format!("{function}({})", string(name)),
            _ => format!("{function}({}, {options})", string(name)),
        }
    }

    fn ty(&mut self, name: &str, ty: &Type) -> String {
        let time = |precision: &Option<u32>, zone: bool| {
            let precision = precision.map(|p| format!("precision: {p}"));
            let zone = zone.then(|| "withTimezone: true".to_string());
            let all: Vec<String> = precision.into_iter().chain(zone).collect();
            if all.is_empty() {
                String::new()
            } else {
                format!("{{ {} }}", all.join(", "))
            }
        };
        let length = |n: &Option<u32>| n.map(|n| format!("{{ length: {n} }}")).unwrap_or_default();
        match ty {
            Type::List(of) => self.ty(name, of) + ".array()",
            Type::Bool => self.call("boolean", name, ""),
            Type::SmallInt => self.call("smallint", name, ""),
            Type::Int => self.call("integer", name, ""),
            Type::BigInt => self.call("bigint", name, "{ mode: \"bigint\" }"),
            Type::Real => self.call("real", name, ""),
            Type::Double => self.call("doublePrecision", name, ""),
            Type::Decimal(None) => self.call("numeric", name, ""),
            Type::Decimal(Some((p, s))) => self.call(
                "numeric",
                name,
                &format!("{{ precision: {p}, scale: {s} }}"),
            ),
            Type::Text => self.call("text", name, ""),
            Type::VarChar(n) => self.call("varchar", name, &length(n)),
            Type::Char(Some(n)) => self.call("char", name, &format!("{{ length: {n} }}")),
            Type::Uuid => self.call("uuid", name, ""),
            Type::Json => self.call("json", name, ""),
            Type::Jsonb => self.call("jsonb", name, ""),
            Type::Date => self.call("date", name, ""),
            Type::Time { precision, zone } => self.call("time", name, &time(precision, *zone)),
            Type::Timestamp { precision, zone } => {
                self.call("timestamp", name, &time(precision, *zone))
            }
            Type::Native {
                name: native,
                args: None,
            } if native == "interval" => self.call("interval", name, ""),
            Type::Native {
                name: native,
                args: None,
            } if native == "inet" => self.call("inet", name, ""),
            Type::Native {
                name: native,
                args: None,
            } if native == "cidr" => self.call("cidr", name, ""),
            Type::Native {
                name: native,
                args: None,
            } if native == "macaddr" => self.call("macaddr", name, ""),
            Type::Named { name: named, .. } if self.schema.find_enum(named).is_some() => {
                format!("{}({})", self.consts.get(named), string(name))
            }
            _ => {
                self.native = true;
                let data = self.data(ty);
                format!(
                    "native<{data}>({}, {})",
                    string(name),
                    string(&type_sql(ty))
                )
            }
        }
    }

    /// What the usual drivers give for a type that Drizzle does not know.
    fn data(&self, ty: &Type) -> &'static str {
        match ty {
            Type::Bytes => "Uint8Array",
            Type::Native { name, .. } if name == "oid" => "number",
            _ => "string",
        }
    }

    fn default(&mut self, ty: &Type, value: &Value) -> String {
        let plain = matches!(
            ty,
            Type::Text | Type::VarChar(_) | Type::Char(Some(_)) | Type::Uuid | Type::Date
        ) || self.schema.enum_of(ty).is_some();
        let number = matches!(ty, Type::SmallInt | Type::Int | Type::Real | Type::Double);
        let short = |n: &String| n.len() < 16 && n.parse::<f64>().is_ok();
        let code = match value {
            Value::Bool(b) if *ty == Type::Bool => b.to_string(),
            Value::Number(n) if number && short(n) => n.clone(),
            // drizzle-kit writes such quotes as they are.
            Value::Text(text) if plain && !text.contains('\'') => string(text),
            Value::Text(text) if ty.is_list() && self.schema.enum_of(ty.element()).is_some() => {
                match list_items(text) {
                    Some(items) => format!(
                        "[{}]",
                        items
                            .iter()
                            .map(|i| string(i))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    None => self.template(&value_sql(value)),
                }
            }
            Value::EmptyList => "[]".into(),
            Value::Now if matches!(ty, Type::Timestamp { .. }) => return ".defaultNow()".into(),
            Value::RandomUuid if *ty == Type::Uuid => return ".defaultRandom()".into(),
            Value::Sql(sql) => self.template(&format!("({sql})")),
            other => self.template(&value_sql(other)),
        };
        format!(".default({code})")
    }

    fn extras(&mut self, t: &Table, fields: &Fields) -> Vec<String> {
        let mut all = Vec::new();
        if let Some(key) = &t.primary_key
            && !one_usual(t, key, "pkey")
        {
            self.used.insert("primaryKey");
            all.push(format!(
                "primaryKey({{ name: {}, columns: [{}] }})",
                string(&key.name),
                fields.list(&key.columns, "t.")
            ));
        }
        for key in &t.uniques {
            self.used.insert("unique");
            let nulls = if key.nulls_equal {
                ".nullsNotDistinct()"
            } else {
                ""
            };
            all.push(format!(
                "unique({}).on({}){nulls}",
                string(&key.name),
                fields.list(&key.columns, "t.")
            ));
        }
        for check in &t.checks {
            self.used.insert("check");
            all.push(format!(
                "check({}, {})",
                string(&check.name),
                self.template(&check.expression)
            ));
        }
        for key in &t.foreign_keys {
            let Some(target) = self.schema.table(&key.table) else {
                continue;
            };
            self.used.insert("foreignKey");
            let constant = match target.name == t.name {
                true => "t",
                false => self.consts.get(&target.name),
            };
            let theirs = Fields::new(target, camel, &mut Taken::default());
            let mut code = format!(
                "foreignKey({{\n    name: {},\n    columns: [{}],\n    foreignColumns: [{}],\n  }})",
                string(&key.name),
                fields.list(&key.columns, "t."),
                theirs.list(&key.target, &format!("{constant}."))
            );
            for (word, action) in [("onDelete", key.on_delete), ("onUpdate", key.on_update)] {
                if action != Action::NoAction {
                    let _ = write!(code, ".{word}(\"{}\")", action.as_str());
                }
            }
            all.push(code);
        }
        for index in &t.indexes {
            all.push(self.index(index, fields));
        }
        all
    }

    fn index(&mut self, index: &Index, fields: &Fields) -> String {
        let function = if index.unique { "uniqueIndex" } else { "index" };
        self.used.insert(function);
        let parts: Vec<String> = index
            .parts
            .iter()
            .map(|p| match &p.of {
                IndexOf::Column(name) if p.collation.is_none() => {
                    let mut out = format!("t.{}", fields.get(name));
                    if p.descending {
                        out += ".desc()";
                    }
                    match p.nulls_first {
                        Some(true) if !p.descending => out += ".nullsFirst()",
                        Some(false) if p.descending => out += ".nullsLast()",
                        // Its own default is the other one.
                        _ if p.descending => out += ".nullsFirst()",
                        _ => {}
                    }
                    if let Some(class) = &p.class {
                        let _ = write!(out, ".op({})", string(class));
                    }
                    out
                }
                _ => self.template(&index_part(p)),
            })
            .collect();
        let parts = parts.join(", ");
        let mut out = match index.method.as_str() {
            "btree" => format!("{function}({}).on({parts})", string(&index.name)),
            method => format!(
                "{function}({}).using({}, {parts})",
                string(&index.name),
                string(method)
            ),
        };
        if !index.options.is_empty() {
            let options = index.options.iter().map(|o| {
                let (name, value) = o.split_once('=').unwrap_or((o, "on"));
                format!("{}: {}", string(name), string(value))
            });
            let _ = write!(
                out,
                ".with({{ {} }})",
                options.collect::<Vec<_>>().join(", ")
            );
        }
        if let Some(predicate) = &index.predicate {
            let _ = write!(out, ".where({})", self.template(predicate));
        }
        out
    }
}

/// Whether a key has one column, and the name that PostgreSQL gives it.
fn one_usual(t: &Table, key: &Key, suffix: &str) -> bool {
    key.columns.len() == 1 && key.name == default_name(&t.name.name, &[] as &[&str], suffix)
}
