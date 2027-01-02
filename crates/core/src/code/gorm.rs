//! Structs for GORM, in Go.

use super::names::{Taken, go, singular};
use super::{Fields, Types, as_index, forget_comments, forget_storage, string};
use crate::schema::sql::{index_part, type_sql, value_sql};
use crate::schema::*;
use std::collections::BTreeSet;
use std::fmt::Write;

/// What GORM can say.
pub fn fit(mut schema: Schema) -> Schema {
    forget_comments(&mut schema, true);
    schema.schemas.clear();
    schema.enums.clear();
    schema.domains.clear();
    schema.sequences.clear();
    for table in &mut schema.tables {
        forget_storage(table);
        for column in &mut table.columns {
            if let Some(computed) = &mut column.computed {
                computed.stored = true;
            }
            if let Some(auto) = &mut column.auto {
                *auto = Auto::usual(auto.kind, &table.name, &column.name);
            }
        }
        if let Some(key) = &mut table.primary_key {
            key.include.clear();
            key.timing = Timing::Immediate;
            key.name = default_name(&table.name.name, &[] as &[&str], "pkey");
            // It follows the fields.
            let order = table.columns.iter().map(|c| &c.name);
            key.columns = order.filter(|c| key.columns.contains(c)).cloned().collect();
        }
        // A field that is called ID is the key, unless there is another one.
        if table.primary_key.is_none()
            && let Some(id) = table
                .columns
                .iter_mut()
                .find(|c| c.name == "id" || go(&c.name) == "ID")
        {
            id.nullable = false;
            let name = default_name(&table.name.name, &[] as &[&str], "pkey");
            table.primary_key = Some(Key::new(name, vec![id.name.clone()]));
        }
        // Its unique constraints have no name of their own, and only one column.
        table.indexes.extend(table.uniques.drain(..).map(as_index));
        table.indexes.retain(|i| {
            index_tags(i).iter().all(|(_, tag)| !tag.contains(';')) && tag_name(&i.name)
        });
        for check in &mut table.checks {
            check.no_inherit = false;
            check.not_valid = false;
        }
        // Each needs a field, and has its name before a comma.
        table.checks.retain(|c| tag_name(&c.name));
        table.checks.truncate(table.columns.len());
        for key in &mut table.foreign_keys {
            key.timing = Timing::Immediate;
            key.match_full = false;
            key.not_valid = false;
            key.on_delete_columns.clear();
        }
        table.foreign_keys.retain(|k| tag_name(&k.name));
    }
    let names: Vec<Name> = schema.tables.iter().map(|t| t.name.clone()).collect();
    for table in &mut schema.tables {
        table.foreign_keys.retain(|k| names.contains(&k.table));
    }
    cut_circles(&mut schema);
    schema.sort();
    schema
}

/// GORM makes one table after the other, with everything in it. So of tables that lead
/// to each other, one has to do without.
fn cut_circles(schema: &mut Schema) {
    let mut edges: Vec<(Name, Name)> = Vec::new();
    for table in &mut schema.tables {
        let from = table.name.clone();
        table.foreign_keys.retain(|key| {
            let mut reached = vec![&key.table];
            let mut at = 0;
            while let Some(name) = reached.get(at).copied() {
                for (_, next) in edges.iter().filter(|(a, _)| a == name) {
                    if !reached.contains(&next) {
                        reached.push(next);
                    }
                }
                at += 1;
            }
            let own = key.table == from;
            if !own && reached.contains(&&from) {
                return false;
            }
            if !own {
                edges.push((from.clone(), key.table.clone()));
            }
            true
        });
    }
}

/// A name that GORM finds in a tag.
fn tag_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

struct Printer<'a> {
    whole: &'a Schema,
    types: Types,
    imports: BTreeSet<&'static str>,
}

/// What the Go names of types must not be, whatever is imported.
const WORDS: &str = "String Time JSON RawMessage";

pub fn print(schema: &Schema, whole: &Schema) -> String {
    let named = Schema {
        enums: whole.enums.clone(),
        ..schema.clone()
    };
    let mut taken = Taken::new(WORDS);
    let mut p = Printer {
        whole,
        types: Types::new(&named, go, &mut taken),
        imports: BTreeSet::new(),
    };
    let mut out = String::new();
    for e in &whole.enums {
        let name = p.types.get(&e.name);
        comment(&mut out, &e.comment, "");
        let _ = writeln!(out, "type {name} string\n");
        if e.values.is_empty() {
            continue;
        }
        out += "const (\n";
        let values: Vec<String> = e
            .values
            .iter()
            .map(|v| taken.take([format!("{name}{}", go(v))]))
            .collect();
        let wide = values.iter().map(|v| v.chars().count()).max().unwrap_or(0);
        for (constant, value) in values.iter().zip(&e.values) {
            let _ = writeln!(out, "\t{constant:wide$} {name} = {}", string(value));
        }
        out += ")\n\n";
    }
    for t in &schema.tables {
        p.table(&mut out, schema, t, whole.table(&t.name).unwrap_or(t));
    }
    let all = schema
        .tables
        .iter()
        .map(|t| format!("\t\t&{}{{}},\n", p.types.get(&t.name)));
    let _ = write!(
        out,
        "// Models returns one of each, as AutoMigrate takes them.\nfunc Models() []any {{\n\treturn []any{{\n{}\t}}\n}}\n",
        all.collect::<String>()
    );
    let mut head = String::from("\npackage models\n\n");
    match p.imports.len() {
        0 => {}
        _ => {
            head += "import (\n";
            // Those of Go itself come first.
            let (theirs, own): (Vec<&str>, Vec<&str>) =
                p.imports.iter().partition(|i| i.contains('.'));
            own.iter().for_each(|i| head += &format!("\t\"{i}\"\n"));
            if !own.is_empty() && !theirs.is_empty() {
                head.push('\n');
            }
            theirs.iter().for_each(|i| head += &format!("\t\"{i}\"\n"));
            head += ")\n\n";
        }
    }
    head + &out
}

fn comment(out: &mut String, comment: &Option<String>, before: &str) {
    super::remark(out, comment, &format!("{before}//"));
}

/// What stands behind the name of an index in the tags of its columns. The first is the
/// column that has the tag, `None` if it is an expression.
fn index_tags(index: &Index) -> Vec<(Option<&String>, String)> {
    let comma = |text: &str| text.replace(',', "\\,");
    let mut all = Vec::new();
    for (i, part) in index.parts.iter().enumerate() {
        let mut tag = String::new();
        if index.parts.len() > 1 {
            let _ = write!(tag, ",priority:{}", i + 1);
        }
        let column = match &part.of {
            IndexOf::Column(name) if index_part(part) == text::quote(name) => Some(name),
            of => {
                let _ = write!(tag, ",expression:{}", comma(&index_part(part)));
                match of {
                    IndexOf::Column(name) => Some(name),
                    IndexOf::Expression(_) => None,
                }
            }
        };
        if i == 0 {
            if index.unique {
                tag += ",unique";
            }
            if index.method != "btree" {
                let _ = write!(tag, ",type:{}", index.method);
            }
            if let Some(predicate) = &index.predicate {
                let _ = write!(tag, ",where:{}", comma(predicate));
            }
            let mut option = Vec::new();
            if !index.include.is_empty() {
                let include: Vec<String> = index.include.iter().map(|c| text::quote(c)).collect();
                option.push(format!("INCLUDE ({})", include.join(", ")));
            }
            if index.nulls_equal {
                option.push("NULLS NOT DISTINCT".into());
            }
            if !index.options.is_empty() {
                option.push(format!("WITH ({})", index.options.join(", ")));
            }
            if !option.is_empty() {
                let _ = write!(tag, ",option:{}", comma(&option.join(" ")));
            }
        }
        all.push((column, tag));
    }
    all
}

impl Printer<'_> {
    fn table(&mut self, out: &mut String, schema: &Schema, t: &Table, whole: &Table) {
        let name = self.types.get(&t.name).to_string();
        let mut taken = Taken::new("TableName");
        let fields = Fields::new(t, go, &mut taken);
        comment(out, &whole.comment, "");
        let _ = writeln!(out, "type {name} struct {{");
        // The tags of each column.
        let mut tags: Vec<Vec<String>> = t.columns.iter().map(|c| self.tags(t, c)).collect();
        for index in &t.indexes {
            for (column, tag) in index_tags(index) {
                let at = column.and_then(|name| t.columns.iter().position(|c| c.name == *name));
                // An expression can be at any field.
                if let Some(tags) = tags.get_mut(at.unwrap_or(0)) {
                    tags.push(format!("index:{}{tag}", index.name));
                }
            }
        }
        // A field can only have one.
        for (check, tags) in t.checks.iter().zip(&mut tags) {
            tags.push(format!(
                "check:{},{}",
                check.name,
                check.expression.replace(';', "\\;")
            ));
        }
        let mut rows: Vec<[String; 3]> = Vec::new();
        for (c, tags) in t.columns.iter().zip(tags) {
            let ty = self.ty(t, c);
            rows.push([fields.get(&c.name).to_string(), ty, tag(&tags)]);
        }
        for key in &whole.foreign_keys {
            let Some(target) = schema.table(&key.table) else {
                continue;
            };
            let theirs = Fields::new(target, go, &mut Taken::new("TableName"));
            let first = key.columns.first().cloned().unwrap_or_default();
            let bare = ["_id", "Id", "ID"]
                .iter()
                .find_map(|end| first.strip_suffix(end));
            let one = singular(&key.table.name);
            let short = match bare {
                Some(bare) if key.columns.len() == 1 && !bare.is_empty() => bare.to_string(),
                _ if key.columns.len() == 1 => format!("{first}_{one}"),
                _ => one,
            };
            let field = taken.take([go(&short), go(&format!("{short}_relation"))]);
            let mut constraint = format!("constraint:{}", key.name);
            for (word, action) in [("OnUpdate", key.on_update), ("OnDelete", key.on_delete)] {
                if action != Action::NoAction {
                    let _ = write!(constraint, ",{word}:{}", action.as_str().to_uppercase());
                }
            }
            if !constraint.contains(',') {
                constraint.push(',');
            }
            if !t.foreign_keys.iter().any(|k| k.name == key.name) {
                constraint = "constraint:-".into();
            }
            let list = |f: &Fields, columns: &[String]| f.list(columns, "").replace(", ", ",");
            let tags = [
                format!("foreignKey:{}", list(&fields, &key.columns)),
                format!("references:{}", list(&theirs, &key.target)),
                constraint,
            ];
            let ty = format!("*{}", self.types.get(&target.name));
            rows.push([field, ty, tag(&tags)]);
        }
        // As gofmt has them.
        let wide = |i: usize| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0);
        let (a, b) = (wide(0), wide(1));
        for [field, ty, tag] in &rows {
            let _ = writeln!(out, "\t{field:a$} {ty:b$} {tag}");
        }
        let table = match t.name.is_public() {
            true => t.name.name.clone(),
            false => format!("{}.{}", t.name.schema, t.name.name),
        };
        let _ = writeln!(
            out,
            "}}\n\nfunc ({name}) TableName() string {{ return {} }}\n",
            string(&table)
        );
    }

    fn tags(&self, t: &Table, c: &Column) -> Vec<String> {
        let escape = |text: &str| text.replace(';', "\\;");
        let mut tags = vec![format!("column:{}", escape(&c.name))];
        let key = t
            .primary_key
            .as_ref()
            .is_some_and(|k| k.columns.contains(&c.name));
        if key {
            tags.push("primaryKey".into());
        }
        let serial = c.auto.as_ref().is_some_and(|a| a.kind == AutoKind::Serial);
        let integer = c.ty.is_integer();
        if !(integer && (c.auto.is_some() || c.ty != Type::Int && c.ty != Type::SmallInt)) {
            let mut ty = type_sql(&c.ty);
            if let Some(collation) = &c.collation {
                let _ = write!(
                    ty,
                    " COLLATE {}.{}",
                    text::quote(&collation.schema),
                    text::quote(&collation.name)
                );
            }
            tags.push(format!("type:{}", escape(&ty)));
        }
        if serial {
            tags.push("autoIncrement".into());
        } else if key && integer {
            tags.push("autoIncrement:false".into());
        }
        match &c.auto {
            Some(a) if a.kind == AutoKind::ByDefault => tags.push("generated:identity".into()),
            Some(a) if a.kind == AutoKind::Always => tags.push("generated:identity always".into()),
            _ => {}
        }
        if let Some(computed) = &c.computed {
            tags.push(format!("generated:{}", escape(&computed.expression)));
        }
        if !c.nullable && !serial {
            tags.push("not null".into());
        }
        if let Some(value) = &c.default {
            tags.push(format!("default:{}", escape(&self.default(c, value))));
        }
        if let Some(comment) = &c.comment {
            tags.push(format!("comment:{}", escape(comment)));
        }
        if c.computed.is_some() {
            tags.push("->".into());
        }
        tags
    }

    fn default(&self, c: &Column, value: &Value) -> String {
        match value {
            Value::Bool(b) if c.ty == Type::Bool => b.to_string(),
            Value::Number(n) if c.ty.is_integer() => n.clone(),
            // What has brackets is taken as it is.
            other => format!("({})", value_sql(other)),
        }
    }

    fn ty(&mut self, t: &Table, c: &Column) -> String {
        let plain = self.plain(&c.ty);
        let key = t
            .primary_key
            .as_ref()
            .is_some_and(|k| k.columns.contains(&c.name));
        // GORM takes the zero of a type for "not given", and then the default of the
        // column. A pointer can tell both apart.
        let zero = match &c.default {
            None => true,
            Some(Value::Bool(b)) => !b,
            Some(Value::Number(n)) => n.parse::<f64>() == Ok(0.0),
            Some(Value::Text(text)) => text.is_empty(),
            _ => plain.starts_with("time.") || plain.contains(['[', '.']),
        };
        let pointer = !key && c.auto.is_none() && (c.nullable || !zero);
        // These have a nil of their own.
        let own = plain.starts_with("[]") || plain.starts_with("pq.") || plain == "datatypes.JSON";
        if pointer && !own {
            format!("*{plain}")
        } else {
            plain
        }
    }

    fn plain(&mut self, ty: &Type) -> String {
        let ty = self.whole.base(ty);
        let mut from = |import: &'static str, name: &str| {
            self.imports.insert(import);
            name.to_string()
        };
        match ty {
            Type::List(of) => match self.whole.base(of) {
                Type::Bool => from("github.com/lib/pq", "pq.BoolArray"),
                Type::Int => from("github.com/lib/pq", "pq.Int32Array"),
                Type::BigInt | Type::SmallInt => from("github.com/lib/pq", "pq.Int64Array"),
                Type::Real | Type::Double => from("github.com/lib/pq", "pq.Float64Array"),
                Type::Bytes => from("github.com/lib/pq", "pq.ByteaArray"),
                _ => from("github.com/lib/pq", "pq.StringArray"),
            },
            Type::Bool => "bool".into(),
            Type::SmallInt => "int16".into(),
            Type::Int => "int32".into(),
            Type::BigInt => "int64".into(),
            Type::Real => "float32".into(),
            Type::Double => "float64".into(),
            Type::Bytes => "[]byte".into(),
            // That of GORM is always jsonb.
            Type::Json => "string".into(),
            Type::Jsonb => from("gorm.io/datatypes", "datatypes.JSON"),
            Type::Date | Type::Timestamp { .. } => from("time", "time.Time"),
            Type::Native { name, .. } if name == "oid" => "uint32".into(),
            Type::Named { name, .. } if self.whole.find_enum(name).is_some() => {
                self.types.get(name).into()
            }
            // Numbers with digits behind the point keep all of them only as text.
            _ => "string".into(),
        }
    }
}

/// A tag, which is a string in a string.
fn tag(tags: &[String]) -> String {
    let inner = format!("gorm:{}", string(&tags.join(";")));
    match inner.contains('`') {
        true => string(&inner),
        false => format!("`{inner}`"),
    }
}
