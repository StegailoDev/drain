//! One form for equal schemas, and a hash of it.
//!
//! It is made from the model alone, so it stays the same when the way a schema is
//! written changes. What has its usual value is left out, so that a later drain, which
//! knows about more, finds the same hash for a schema that uses nothing of it.

use super::model::*;
use super::sql::{type_sql, value_sql};
use super::text;
use serde_json::{Map, Value as Json, json};

/// Stands before everything that is hashed. Changes if the form below does.
const FORM: &str = "drain schema 1\n";

#[derive(Default)]
struct Object(Map<String, Json>);

impl Object {
    /// Leaves out what is empty.
    fn set(mut self, key: &str, value: impl Into<Json>) -> Self {
        let value = value.into();
        let empty = match &value {
            Json::Null | Json::Bool(false) => true,
            Json::Array(list) => list.is_empty(),
            Json::Object(map) => map.is_empty(),
            _ => false,
        };
        if !empty {
            self.0.insert(key.into(), value);
        }
        self
    }
}

impl From<Object> for Json {
    fn from(object: Object) -> Self {
        Self::Object(object.0)
    }
}

/// Things by their names.
fn map<T>(list: &[T], name: impl Fn(&T) -> String, form: impl Fn(&T) -> Json) -> Json {
    list.iter().map(|x| (name(x), form(x))).collect()
}

/// A name that cannot be mistaken for another one.
fn full(name: &Name) -> String {
    format!("{}.{}", text::quote(&name.schema), text::quote(&name.name))
}

fn name(name: &Option<Name>) -> Json {
    name.as_ref().map(full).into()
}

pub fn options(o: &SequenceOptions) -> Json {
    Object::default()
        .set("start", o.start)
        .set("step", o.step)
        .set("min", o.min)
        .set("max", o.max)
        .set("cache", o.cache)
        .set("cycle", o.cycle)
        .into()
}

fn timing(t: Timing) -> Json {
    match t {
        Timing::Immediate => Json::Null,
        Timing::Deferrable => "deferrable".into(),
        Timing::Deferred => "deferred".into(),
    }
}

fn action(a: Action) -> Json {
    match a {
        Action::NoAction => Json::Null,
        other => other.as_str().into(),
    }
}

pub fn column(c: &Column) -> Json {
    let auto = c.auto.as_ref().map(|a| {
        let kind = match a.kind {
            AutoKind::ByDefault => "by default",
            AutoKind::Always => "always",
            AutoKind::Serial => "serial",
        };
        let object = Object::default().set("kind", kind);
        Json::from(
            object
                .set("sequence", full(&a.sequence))
                .set("options", options(&a.options)),
        )
    });
    let computed = c.computed.as_ref();
    Object::default()
        .set("type", type_sql(&c.ty))
        .set("nullable", c.nullable)
        .set("default", c.default.as_ref().map(value_sql))
        .set("auto", auto)
        .set("computed", computed.map(|x| x.expression.clone()))
        .set("virtual", computed.is_some_and(|x| !x.stored))
        .set("collation", name(&c.collation))
        .set("comment", c.comment.clone())
        .into()
}

pub fn key(k: &Key) -> Json {
    Object::default()
        .set("columns", k.columns.clone())
        .set("include", k.include.clone())
        .set("nulls_equal", k.nulls_equal)
        .set("timing", timing(k.timing))
        .set("comment", k.comment.clone())
        .into()
}

pub fn check(c: &Check) -> Json {
    Object::default()
        .set("expression", c.expression.clone())
        .set("no_inherit", c.no_inherit)
        .set("not_valid", c.not_valid)
        .set("comment", c.comment.clone())
        .into()
}

pub fn foreign_key(k: &ForeignKey) -> Json {
    Object::default()
        .set("columns", k.columns.clone())
        .set("table", full(&k.table))
        .set("target", k.target.clone())
        .set("on_delete", action(k.on_delete))
        .set("on_update", action(k.on_update))
        .set("on_delete_columns", k.on_delete_columns.clone())
        .set("match_full", k.match_full)
        .set("timing", timing(k.timing))
        .set("not_valid", k.not_valid)
        .set("comment", k.comment.clone())
        .into()
}

pub fn index(i: &Index) -> Json {
    let parts = i.parts.iter().map(|p| {
        let object = match &p.of {
            IndexOf::Column(name) => Object::default().set("column", name.clone()),
            IndexOf::Expression(sql) => Object::default().set("expression", sql.clone()),
        };
        let usual = p.nulls_first.is_none_or(|first| first == p.descending);
        let nulls = (!usual).then_some(if p.descending { "last" } else { "first" });
        object
            .set("collation", name(&p.collation))
            .set("class", p.class.clone())
            .set("descending", p.descending)
            .set("nulls", nulls)
            .into()
    });
    Object::default()
        .set("unique", i.unique)
        .set("nulls_equal", i.nulls_equal)
        .set("method", (i.method != "btree").then(|| i.method.clone()))
        .set("parts", parts.collect::<Vec<Json>>())
        .set("include", i.include.clone())
        .set("options", i.options.clone())
        .set("predicate", i.predicate.clone())
        .set("comment", i.comment.clone())
        .into()
}

pub fn constraint(c: &Constraint) -> Json {
    Object::default()
        .set("definition", text::expression(&c.definition))
        .set("comment", c.comment.clone())
        .into()
}

/// What belongs to no single part of it.
pub fn table_itself(t: &Table) -> Json {
    let part = t.partition_of.as_ref();
    Object::default()
        .set("unlogged", t.unlogged)
        .set("options", t.options.clone())
        .set("partition_by", t.partition_by.clone())
        .set("partition_of", part.map(|(of, _)| full(of)))
        .set("partition", part.map(|(_, rows)| rows.clone()))
        .set("inherits", t.inherits.iter().map(full).collect::<Vec<_>>())
        .set("comment", t.comment.clone())
        .into()
}

fn table(t: &Table) -> Json {
    Object(match table_itself(t) {
        Json::Object(map) => map,
        _ => Map::new(),
    })
    .set("columns", map(&t.columns, |c| c.name.clone(), column))
    .set(
        "primary_key",
        t.primary_key.as_ref().map(|k| json!({ &k.name: key(k) })),
    )
    .set("uniques", map(&t.uniques, |k| k.name.clone(), key))
    .set("checks", map(&t.checks, |c| c.name.clone(), check))
    .set(
        "foreign_keys",
        map(&t.foreign_keys, |k| k.name.clone(), foreign_key),
    )
    .set("indexes", map(&t.indexes, |i| i.name.clone(), index))
    .set(
        "constraints",
        map(&t.constraints, |c| c.name.clone(), constraint),
    )
    .into()
}

pub fn namespace(s: &Namespace) -> Json {
    json!({ "comment": s.comment })
}

pub fn extension(e: &Extension) -> Json {
    json!({ "schema": e.schema })
}

pub fn words(e: &Enum) -> Json {
    Object::default()
        .set("values", e.values.clone())
        .set("comment", e.comment.clone())
        .into()
}

pub fn domain(d: &Domain) -> Json {
    Object::default()
        .set("type", type_sql(&d.ty))
        .set("nullable", d.nullable)
        .set("default", d.default.as_ref().map(value_sql))
        .set("collation", name(&d.collation))
        .set("checks", map(&d.checks, |c| c.name.clone(), check))
        .set("comment", d.comment.clone())
        .into()
}

pub fn sequence(s: &Sequence) -> Json {
    let owner = s.owned_by.as_ref();
    Object::default()
        .set("type", type_sql(&s.ty))
        .set("options", options(&s.options))
        .set(
            "owned_by",
            owner.map(|(table, column)| json!([full(table), column])),
        )
        .set("comment", s.comment.clone())
        .into()
}

pub fn view(v: &View) -> Json {
    Object::default()
        .set("materialized", v.materialized)
        .set("definition", text::expression(&v.definition))
        .set("options", v.options.clone())
        .set("indexes", map(&v.indexes, |i| i.name.clone(), index))
        .set("comment", v.comment.clone())
        .into()
}

pub fn function(f: &Function) -> Json {
    Object::default()
        .set("definition", f.definition.clone())
        .set("comment", f.comment.clone())
        .into()
}

pub fn trigger(t: &Trigger) -> Json {
    let fires = match t.fires {
        Fires::Usually => None,
        Fires::Never => Some("never"),
        Fires::OnReplicas => Some("replica"),
        Fires::Always => Some("always"),
    };
    Object::default()
        .set("definition", text::expression(&t.definition))
        .set("fires", fires)
        .set("comment", t.comment.clone())
        .into()
}

pub fn other(o: &Other) -> Json {
    text::expression(&o.definition).into()
}

fn canonical(s: &Schema) -> Json {
    Object::default()
        .set("schemas", map(&s.schemas, |x| x.name.clone(), namespace))
        .set(
            "extensions",
            map(&s.extensions, |x| x.name.clone(), extension),
        )
        .set("enums", map(&s.enums, |x| full(&x.name), words))
        .set("domains", map(&s.domains, |x| full(&x.name), domain))
        .set("sequences", map(&s.sequences, |x| full(&x.name), sequence))
        .set("tables", map(&s.tables, |x| full(&x.name), table))
        .set("views", map(&s.views, |x| full(&x.name), view))
        .set(
            "functions",
            map(
                &s.functions,
                |x| format!("{}({})", full(&x.name), x.arguments),
                function,
            ),
        )
        .set(
            "triggers",
            map(
                &s.triggers,
                |x| format!("{} {}", full(&x.on), x.name),
                trigger,
            ),
        )
        .set(
            "other",
            map(&s.other, |x| format!("{} {}", x.kind, x.name), other),
        )
        .into()
}

/// JSON with sorted names, whatever the map does with them.
fn write(value: &Json, out: &mut String) {
    match value {
        Json::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for key in keys {
                *out += &Json::from(key.as_str()).to_string();
                out.push(':');
                write(&map[key], out);
                out.push(',');
            }
            out.push('}');
        }
        Json::Array(list) => {
            out.push('[');
            for item in list {
                write(item, out);
                out.push(',');
            }
            out.push(']');
        }
        other => *out += &other.to_string(),
    }
}

impl Schema {
    /// A hash, 64 letters and digits, that two schemas share only if they are the same.
    ///
    /// The order in which things were made makes no difference, nor does that of the
    /// columns, as a migration can only add them at the end.
    pub fn fingerprint(&self) -> String {
        let mut text = FORM.to_string();
        write(&canonical(self), &mut text);
        blake3::hash(text.as_bytes()).to_hex().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays() {
        // If this fails, schemas that somebody has noted down are not recognized any
        // more. Then `FORM` has to change too.
        let empty = Schema::default();
        let same = "drain schema 1\n{}";
        assert_eq!(
            empty.fingerprint(),
            blake3::hash(same.as_bytes()).to_hex().to_string()
        );

        let mut t = Table::new(Name::public("t"));
        t.columns = vec![Column::new("a", Type::Int), Column::new("b", Type::Text)];
        let a = Schema {
            tables: vec![t.clone(), Table::new(Name::new("app", "t"))],
            ..Schema::default()
        };
        t.columns.reverse();
        let mut b = Schema {
            tables: vec![Table::new(Name::new("app", "t")), t],
            ..Schema::default()
        };
        assert_eq!(a.fingerprint(), b.fingerprint());
        b.tables[1].columns[0].nullable = true;
        assert_ne!(a.fingerprint(), b.fingerprint());
        let text = r#"{"tables":{"app.t":{},"public.t":{"columns":{"a":{"type":"integer",},"b":{"type":"text",},},},},}"#;
        let hash = blake3::hash(format!("{FORM}{text}").as_bytes());
        assert_eq!(a.fingerprint(), hash.to_hex().to_string());
    }
}
