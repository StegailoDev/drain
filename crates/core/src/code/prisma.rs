//! `schema.prisma`, for Prisma Client 7.

use super::names::{Taken, camel, pascal, plural, singular};
use super::{Limit, Types, as_index, forget_comments, forget_storage, list_items, remark, string};
use crate::schema::sql::{type_sql, value_sql};
use crate::schema::*;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

/// What Prisma can say.
pub fn fit(mut schema: Schema, notes: &mut Vec<Limit>) -> Schema {
    forget_comments(&mut schema, false);
    schema.sequences.clear();
    let whole = schema.clone();
    schema.domains.clear();
    for table in &mut schema.tables {
        forget_storage(table);
        table.checks.clear();
        whole.unfold(table);
        for column in &mut table.columns {
            column.collation = None;
            // Which the client reads, and everybody else can write.
            if column.computed.take().is_some() {
                notes.push(note(
                    &table.name,
                    &column.name,
                    "is computed, which the client must not set",
                ));
            }
            if column.ty.is_list() {
                column.nullable = true;
            }
            if let Some(auto) = &mut column.auto {
                *auto = Auto::usual(AutoKind::Serial, &table.name, &column.name);
            }
            if native(&whole, column.ty.element()).is_none() {
                notes.push(note(
                    &table.name,
                    &column.name,
                    "has a type that the client cannot read",
                ));
            }
        }
        if let Some(key) = &mut table.primary_key {
            key.include.clear();
            key.timing = Timing::Immediate;
        }
        table.indexes.extend(table.uniques.drain(..).map(as_index));
        // A unique index without its condition would be another rule.
        table
            .indexes
            .retain(|i| i.predicate.is_none() && METHODS.iter().any(|(m, _)| *m == i.method));
        table
            .indexes
            .retain(|i| i.parts.iter().all(|p| matches!(p.of, IndexOf::Column(_))));
        table.indexes.retain(|i| !i.unique || i.method == "btree");
        for index in &mut table.indexes {
            index.include.clear();
            index.nulls_equal = false;
            index.options.clear();
            for part in &mut index.parts {
                part.collation = None;
                part.nulls_first = None;
                if index.unique {
                    part.class = None;
                }
            }
        }
    }
    // A relation leads to something that is unique, and has the same types.
    let all = schema.tables.clone();
    for table in &mut schema.tables {
        let columns = table.columns.clone();
        table.foreign_keys.retain(|key| {
            let Some(target) = all.iter().find(|t| t.name == key.table) else {
                return false;
            };
            let scalar = |columns: &[Column], name: &String| {
                let column = columns.iter().find(|c| c.name == *name)?;
                native(&whole, &column.ty).map(|(scalar, _)| scalar)
            };
            let mut pairs = key.columns.iter().zip(&key.target);
            unique_sets(target).any(|set| same_set(set, &key.target))
                && pairs.all(|(own, their)| {
                    let own = scalar(&columns, own);
                    own.is_some() && own == scalar(&target.columns, their)
                })
        });
        for key in &mut table.foreign_keys {
            key.timing = Timing::Immediate;
            key.match_full = false;
            key.not_valid = false;
            key.on_delete_columns.clear();
        }
        if !has_id(table) {
            let message = "has no key, so the client leaves it out";
            notes.push(Limit {
                kind: "table".into(),
                table: None,
                name: table.name.to_string(),
                message: message.into(),
            });
        }
    }
    schema.sort();
    schema
}

fn note(table: &Name, column: &str, message: &str) -> Limit {
    Limit {
        kind: "column".into(),
        table: Some(table.to_string()),
        name: column.into(),
        message: message.into(),
    }
}

const METHODS: &[(&str, &str)] = &[
    ("btree", "BTree"),
    ("hash", "Hash"),
    ("gist", "Gist"),
    ("gin", "Gin"),
    ("spgist", "SpGist"),
    ("brin", "Brin"),
];

fn column_of(part: &IndexPart) -> &String {
    match &part.of {
        IndexOf::Column(name) | IndexOf::Expression(name) => name,
    }
}

/// The columns of the key, and of each unique index.
fn unique_sets(table: &Table) -> impl Iterator<Item = Vec<&String>> {
    let key = table.primary_key.iter().map(|k| k.columns.iter().collect());
    let indexes = table.indexes.iter().filter(|i| i.unique);
    key.chain(indexes.map(|i| i.parts.iter().map(column_of).collect()))
}

fn same_set(a: Vec<&String>, b: &[String]) -> bool {
    a.len() == b.len() && b.iter().all(|x| a.contains(&x))
}

/// Whether a row can be found by something that always has a value.
fn has_id(table: &Table) -> bool {
    unique_sets(table).any(|set| {
        set.iter().all(|name| {
            let column = table.column(name);
            column.is_some_and(|c| {
                !c.nullable && (c.auto.is_some() || !matches!(c.ty, Type::List(_)))
            })
        })
    })
}

/// The type in the client, and the one in the database if it is not what Prisma takes
/// for it. `None` if the client has none.
fn native(schema: &Schema, ty: &Type) -> Option<(&'static str, String)> {
    let with = |name: &str, n: &Option<u32>| match n {
        Some(n) => format!("{name}({n})"),
        None => name.to_string(),
    };
    Some(match ty {
        Type::List(of) => return native(schema, of),
        Type::Bool => ("Boolean", String::new()),
        Type::SmallInt => ("Int", "SmallInt".into()),
        Type::Int => ("Int", String::new()),
        Type::BigInt => ("BigInt", String::new()),
        Type::Real => ("Float", "Real".into()),
        Type::Double => ("Float", String::new()),
        Type::Decimal(None) => ("Decimal", "Decimal".into()),
        Type::Decimal(Some((p, s))) => ("Decimal", format!("Decimal({p}, {s})")),
        Type::Text => ("String", String::new()),
        Type::VarChar(n) => ("String", with("VarChar", n)),
        Type::Char(n @ Some(_)) => ("String", with("Char", n)),
        Type::Bytes => ("Bytes", String::new()),
        Type::Uuid => ("String", "Uuid".into()),
        Type::Json => ("Json", "Json".into()),
        Type::Jsonb => ("Json", String::new()),
        Type::Date => ("DateTime", "Date".into()),
        Type::Time { precision, zone } => (
            "DateTime",
            with(
                if *zone { "Timetz" } else { "Time" },
                &precision.or(Some(6)),
            ),
        ),
        Type::Timestamp { precision, zone } => {
            let name = if *zone { "Timestamptz" } else { "Timestamp" };
            ("DateTime", with(name, &precision.or(Some(6))))
        }
        Type::Native { name, args } => {
            let name = match name.as_str() {
                "inet" => "Inet",
                "money" => return Some(("Decimal", "Money".into())),
                "oid" => return Some(("Int", "Oid".into())),
                "xml" => "Xml",
                "bit" => "Bit",
                "varbit" => "VarBit",
                _ => return None,
            };
            let args = args.as_ref().map(|a| format!("({a})")).unwrap_or_default();
            ("String", format!("{name}{args}"))
        }
        Type::Named { name, args: None } if name.name == "citext" => ("String", "Citext".into()),
        Type::Named { name, .. } if schema.find_enum(name).is_some() => ("", String::new()),
        _ => return None,
    })
}

/// A name that Prisma takes. Others get a `@map`.
fn ascii(name: String) -> String {
    let name: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    match name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        true => name,
        false => format!("n{name}"),
    }
}

fn model(name: &str) -> String {
    let name = ascii(pascal(name));
    name[..1].to_uppercase() + &name[1..]
}

fn field(name: &str) -> String {
    ascii(camel(name))
}

/// What one side of a foreign key is called, and its other side.
struct Relation {
    /// If there is more than one between both.
    name: Option<String>,
    here: String,
    there: String,
    /// Whether the other side has at most one.
    single: bool,
}

struct Names {
    models: Types,
    fields: HashMap<Name, HashMap<String, String>>,
    relations: HashMap<(Name, String), Relation>,
}

impl Names {
    fn new(schema: &Schema) -> Self {
        let reserved = "String Boolean Int BigInt Float Decimal DateTime Json Bytes Unsupported \
            Prisma PrismaClient Model";
        let models = Types::new(schema, model, &mut Taken::new(reserved));
        let mut taken: HashMap<&Name, Taken> = HashMap::new();
        let mut fields = HashMap::new();
        for t in &schema.tables {
            let own = taken.entry(&t.name).or_default();
            let all = t.columns.iter().map(|c| {
                let name = field(&c.name);
                let other = format!("{name}_");
                (c.name.clone(), own.take([name, other]))
            });
            fields.insert(t.name.clone(), all.collect());
        }
        let keys = || {
            schema
                .tables
                .iter()
                .flat_map(|t| t.foreign_keys.iter().map(move |k| (t, k)))
        };
        let mut relations = HashMap::new();
        for (t, key) in keys() {
            let pair = |a: &Name, b: &Name| (a.clone().min(b.clone()), a.clone().max(b.clone()));
            let between =
                keys().filter(|(u, k)| pair(&u.name, &k.table) == pair(&t.name, &key.table));
            let many = between.count() > 1 || t.name == key.table;
            // `owner_id` leads to an `owner`, and `owner` to an `ownerUser`.
            let target = singular(&key.table.name);
            let first = key.columns.first().cloned().unwrap_or_default();
            let bare = ["_id", "Id", "ID"]
                .iter()
                .find_map(|end| first.strip_suffix(end));
            let short = match bare {
                Some(bare) if key.columns.len() == 1 && !bare.is_empty() => bare.to_string(),
                _ if key.columns.len() == 1 => format!("{first}_{target}"),
                _ => target,
            };
            let own = taken.entry(&t.name).or_default();
            let here = own.take([field(&short), field(&format!("{short}_relation"))]);
            let single = unique_sets(t).any(|set| set.into_iter().eq(&key.columns));
            let word = match single {
                true => singular(&t.name.name),
                false => plural(&singular(&t.name.name)),
            };
            let long = format!("{word}_by_{}", key.columns.join("_and_"));
            let theirs = taken.entry(&key.table).or_default();
            let there = match many {
                true => theirs.take([field(&long)]),
                false => theirs.take([field(&word), field(&long)]),
            };
            let name = many.then(|| key.name.clone());
            relations.insert(
                (t.name.clone(), key.name.clone()),
                Relation {
                    name,
                    here,
                    there,
                    single,
                },
            );
        }
        Self {
            models,
            fields,
            relations,
        }
    }

    fn list(&self, table: &Name, columns: &[String]) -> String {
        let all = columns.iter().map(|c| self.fields[table][c].as_str());
        all.collect::<Vec<_>>().join(", ")
    }
}

pub fn print(schema: &Schema, whole: &Schema) -> String {
    let names = Names::new(schema);
    let several = schema.schemas.iter().any(|s| s.name != "public");
    let mut out = String::from(
        "\ngenerator client {\n  provider = \"prisma-client\"\n  output   = \"./generated/prisma\"\n}\n\n\
         datasource db {\n  provider = \"postgresql\"\n",
    );
    if several {
        let mut all: HashSet<&str> = schema.schemas.iter().map(|s| s.name.as_str()).collect();
        all.insert("public");
        let mut all: Vec<String> = all.into_iter().map(string).collect();
        all.sort();
        let _ = writeln!(out, "  schemas  = [{}]", all.join(", "));
    }
    out += "}\n";
    for e in &schema.enums {
        let comment = whole.find_enum(&e.name).and_then(|e| e.comment.clone());
        out.push('\n');
        remark(&mut out, &comment, "///");
        let name = names.models.get(&e.name);
        let _ = writeln!(out, "enum {name} {{");
        for (value, word) in e.values.iter().zip(values(e)) {
            let map = if *value == word {
                String::new()
            } else {
                format!(" @map({})", string(value))
            };
            let _ = writeln!(out, "  {word}{map}");
        }
        out += &ending(name, &e.name, false, several);
    }
    for t in &schema.tables {
        table(
            &mut out,
            schema,
            t,
            whole.table(&t.name).unwrap_or(t),
            &names,
            several,
        );
    }
    out
}

/// What the values of an enum are called.
fn values(e: &Enum) -> Vec<String> {
    let mut taken = Taken::default();
    let word = |v: &String| {
        let plain: String = v
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let plain = ascii(plain);
        taken.take([plain.clone(), format!("{plain}_")])
    };
    e.values.iter().map(word).collect()
}

fn ending(shown: &str, name: &Name, ignored: bool, several: bool) -> String {
    let mut out = String::new();
    if shown != name.name {
        let _ = writeln!(out, "  @@map({})", string(&name.name));
    }
    if ignored {
        out += "  @@ignore\n";
    }
    if several {
        let _ = writeln!(out, "  @@schema({})", string(&name.schema));
    }
    match out.is_empty() {
        true => "}\n".into(),
        false => format!("\n{out}}}\n"),
    }
}

fn table(
    out: &mut String,
    schema: &Schema,
    t: &Table,
    whole: &Table,
    names: &Names,
    several: bool,
) {
    let name = names.models.get(&t.name);
    let id = has_id(t);
    out.push('\n');
    remark(out, &whole.comment, "///");
    let _ = writeln!(out, "model {name} {{");
    // Columns below each other, as Prisma's own formatter has them.
    let mut rows: Vec<[String; 3]> = Vec::new();
    for c in &t.columns {
        let theirs = whole.column(&c.name);
        let mut comment = String::new();
        remark(
            &mut comment,
            &theirs.and_then(|c| c.comment.clone()),
            "  ///",
        );
        let computed = theirs.is_some_and(|c| c.computed.is_some());
        let shown = &names.fields[&t.name][&c.name];
        let (ty, rest) = column(schema, names, t, c, computed);
        rows.push([format!("{comment}  {shown}"), ty, rest]);
    }
    for key in &t.foreign_keys {
        let relation = &names.relations[&(t.name.clone(), key.name.clone())];
        let optional = key
            .columns
            .iter()
            .any(|c| t.column(c).is_some_and(|c| c.nullable));
        let mut inner = Vec::new();
        inner.extend(relation.name.as_deref().map(string));
        inner.push(format!("fields: [{}]", names.list(&t.name, &key.columns)));
        inner.push(format!(
            "references: [{}]",
            names.list(&key.table, &key.target)
        ));
        // Its own defaults are others than those of PostgreSQL.
        inner.push(format!("onDelete: {}", action(key.on_delete)));
        inner.push(format!("onUpdate: {}", action(key.on_update)));
        if key.name != default_name(&t.name.name, &key.columns, "fkey") {
            inner.push(format!("map: {}", string(&key.name)));
        }
        let ty = format!(
            "{}{}",
            names.models.get(&key.table),
            if optional { "?" } else { "" }
        );
        rows.push([
            format!("  {}", relation.here),
            ty,
            format!("@relation({})", inner.join(", ")),
        ]);
    }
    for other in &schema.tables {
        for key in other.foreign_keys.iter().filter(|k| k.table == t.name) {
            let relation = &names.relations[&(other.name.clone(), key.name.clone())];
            let ty = format!(
                "{}{}",
                names.models.get(&other.name),
                if relation.single { "?" } else { "[]" }
            );
            let mut rest = relation
                .name
                .as_deref()
                .map(|n| format!("@relation({})", string(n)))
                .unwrap_or_default();
            if !has_id(other) && id {
                rest = format!("{rest} @ignore").trim().into();
            }
            rows.push([format!("  {}", relation.there), ty, rest]);
        }
    }
    let wide = |i: usize| {
        let last = |row: &[String; 3]| row[i].lines().last().map_or(0, |l| l.chars().count());
        rows.iter().map(last).max().unwrap_or(0)
    };
    let (a, b) = (wide(0), wide(1));
    for [name, ty, rest] in &rows {
        let used = name.lines().last().map_or(0, |l| l.chars().count());
        let line = format!("{name}{:1$} {ty:b$} {rest}", "", a - used);
        let _ = writeln!(out, "{}", line.trim_end());
    }

    let mut lines = Vec::new();
    if let Some(key) = &t.primary_key
        && key.columns.len() != 1
    {
        let map = match key.name == default_name(&t.name.name, &[] as &[&str], "pkey") {
            true => String::new(),
            false => format!(", map: {}", string(&key.name)),
        };
        lines.push(format!(
            "@@id([{}]{map})",
            names.list(&t.name, &key.columns)
        ));
    }
    let (first, last): (Vec<&Index>, Vec<&Index>) = t.indexes.iter().partition(|i| i.unique);
    for index in first.into_iter().chain(last) {
        if index.unique && index.parts.len() == 1 && !index.parts[0].descending {
            continue;
        }
        let fields: Vec<String> = index
            .parts
            .iter()
            .map(|p| {
                let mut inner = Vec::new();
                if let Some(class) = &p.class {
                    inner.push(format!("ops: raw({})", string(class)));
                }
                if p.descending {
                    inner.push("sort: Desc".into());
                }
                let name = &names.fields[&t.name][column_of(p)];
                match inner.is_empty() {
                    true => name.clone(),
                    false => format!("{name}({})", inner.join(", ")),
                }
            })
            .collect();
        let mut line = format!(
            "@@{}([{}]",
            if index.unique { "unique" } else { "index" },
            fields.join(", ")
        );
        let columns: Vec<&String> = index.parts.iter().map(column_of).collect();
        if index.name
            != default_name(
                &t.name.name,
                &columns,
                if index.unique { "key" } else { "idx" },
            )
        {
            let _ = write!(line, ", map: {}", string(&index.name));
        }
        if let Some((_, method)) = METHODS
            .iter()
            .find(|(m, _)| *m == index.method && *m != "btree")
        {
            let _ = write!(line, ", type: {method}");
        }
        lines.push(line + ")");
    }
    if !lines.is_empty() {
        out.push('\n');
    }
    for line in &lines {
        let _ = writeln!(out, "  {line}");
    }
    let end = ending(name, &t.name, !id, several);
    *out += if lines.is_empty() {
        &end
    } else {
        end.trim_start_matches('\n')
    };
}

fn column(
    schema: &Schema,
    names: &Names,
    t: &Table,
    c: &Column,
    computed: bool,
) -> (String, String) {
    let shown = &names.fields[&t.name][&c.name];
    let mut rest = Vec::new();
    let element = c.ty.element();
    let found = native(schema, element);
    let (mut ty, in_database) = match (&found, schema.enum_of(element)) {
        (_, Some(e)) => (names.models.get(&e.name).to_string(), String::new()),
        (Some((ty, native)), _) => (ty.to_string(), native.clone()),
        (None, _) => (
            format!("Unsupported({})", string(&type_sql(&c.ty))),
            String::new(),
        ),
    };
    if c.ty.is_list() && found.is_some() {
        ty += "[]";
    } else if c.nullable {
        ty += "?";
    }
    if let Some(key) = &t.primary_key
        && key.columns == [c.name.clone()]
    {
        rest.push(
            match key.name == default_name(&t.name.name, &[] as &[&str], "pkey") {
                true => "@id".into(),
                false => format!("@id(map: {})", string(&key.name)),
            },
        );
    }
    for index in t.indexes.iter().filter(|i| i.unique && i.parts.len() == 1) {
        if column_of(&index.parts[0]) == &c.name && !index.parts[0].descending {
            rest.push(
                match index.name == default_name(&t.name.name, &[&c.name], "key") {
                    true => "@unique".into(),
                    false => format!("@unique(map: {})", string(&index.name)),
                },
            );
        }
    }
    if c.auto.is_some() {
        rest.push("@default(autoincrement())".into());
    } else if let Some(value) = &c.default {
        rest.push(format!("@default({})", default(schema, &c.ty, value)));
    } else if computed && !c.nullable {
        // Something that the client need not give.
        rest.push("@default(dbgenerated())".into());
    }
    if *shown != c.name {
        rest.push(format!("@map({})", string(&c.name)));
    }
    if !in_database.is_empty() {
        rest.push(format!("@db.{in_database}"));
    }
    (ty, rest.join(" "))
}

fn default(schema: &Schema, ty: &Type, value: &Value) -> String {
    let word = |ty: &Type, value: &str| -> Option<String> {
        let e = schema.enum_of(ty)?;
        let at = e.values.iter().position(|v| v == value)?;
        values(e).get(at).cloned()
    };
    let short = |n: &String| n.len() < 16 && !n.contains(['e', 'E', 'N', 'I']);
    let found = match value {
        Value::Bool(b) if *ty == Type::Bool => Some(b.to_string()),
        Value::Number(n) if ty.is_integer() && !n.contains('.') => Some(n.clone()),
        Value::Number(n)
            if matches!(ty, Type::Real | Type::Double | Type::Decimal(_)) && short(n) =>
        {
            Some(n.clone())
        }
        Value::Text(text) if matches!(ty, Type::Text | Type::VarChar(_) | Type::Char(_)) => {
            Some(string(text))
        }
        Value::Text(text) if schema.enum_of(ty).is_some() => word(ty, text),
        Value::Text(text) if ty.is_list() && schema.enum_of(ty.element()).is_some() => {
            let items = list_items(text).unwrap_or_default();
            let words: Option<Vec<String>> = items.iter().map(|i| word(ty.element(), i)).collect();
            words
                .filter(|w| !w.is_empty())
                .map(|w| format!("[{}]", w.join(", ")))
        }
        Value::EmptyList if native(schema, ty).is_some() => Some("[]".into()),
        Value::Now if matches!(ty, Type::Timestamp { .. } | Type::Date) => Some("now()".into()),
        _ => None,
    };
    found.unwrap_or_else(|| {
        let sql = match value {
            Value::Sql(sql) => format!("({sql})"),
            other => value_sql(other),
        };
        format!("dbgenerated({})", string(&sql))
    })
}

fn action(action: Action) -> &'static str {
    match action {
        Action::NoAction => "NoAction",
        Action::Restrict => "Restrict",
        Action::Cascade => "Cascade",
        Action::SetNull => "SetNull",
        Action::SetDefault => "SetDefault",
    }
}
