//! Types for the rows of sqlx, in Rust, and functions for one row.

use super::names::{Taken, pascal, snake};
use super::{Fields, Limit, Types, remark, string};
use crate::schema::*;
use std::collections::BTreeSet;
use std::fmt::Write;

const WORDS: &str = "as async await break const continue crate dyn else enum extern false fn for \
    gen if impl in let loop match mod move mut pub ref return self Self static struct super trait \
    true type unsafe use where while abstract become box do final macro override priv try typeof \
    unsized virtual yield db";

const CLASSES: &str = "Option Vec String Some None Ok Err Result Box Self Decimal Uuid Value \
    PgInterval PgRange PgMoney PgTimeTz Oid IpNetwork MacAddress BitVec NaiveDate NaiveTime \
    NaiveDateTime DateTime Utc FixedOffset PgExecutor PgHstore PgLTree PgPoint PgLine PgLSeg PgBox \
    PgPath PgPolygon PgCircle";

fn types(schema: &Schema) -> Types {
    Types::new(schema, pascal, &mut Taken::new(CLASSES))
}

fn fields(table: &Table) -> Fields {
    Fields::new(table, snake, &mut Taken::new(WORDS))
}

/// The type of a column, and the feature of sqlx that it needs. `None` if it has none.
fn rust(schema: &Schema, types: &Types, ty: &Type) -> Option<(String, &'static str)> {
    let plain = |name: &str| Some((name.to_string(), ""));
    let range =
        |inner: &str, feature| Some((format!("sqlx::postgres::types::PgRange<{inner}>"), feature));
    match ty {
        Type::List(of) => {
            let (of, feature) = rust(schema, types, of)?;
            Some((format!("Vec<{of}>"), feature))
        }
        Type::Bool => plain("bool"),
        Type::SmallInt => plain("i16"),
        Type::Int => plain("i32"),
        Type::BigInt => plain("i64"),
        Type::Real => plain("f32"),
        Type::Double => plain("f64"),
        Type::Decimal(_) => Some(("sqlx::types::Decimal".into(), "rust_decimal")),
        Type::Text | Type::VarChar(_) | Type::Char(Some(_)) => plain("String"),
        Type::Bytes => plain("Vec<u8>"),
        Type::Uuid => Some(("sqlx::types::Uuid".into(), "uuid")),
        Type::Json | Type::Jsonb => Some(("sqlx::types::JsonValue".into(), "json")),
        Type::Date => Some(("sqlx::types::chrono::NaiveDate".into(), "chrono")),
        Type::Time { zone: false, .. } => Some(("sqlx::types::chrono::NaiveTime".into(), "chrono")),
        Type::Time { zone: true, .. } => Some(("sqlx::postgres::types::PgTimeTz".into(), "chrono")),
        Type::Timestamp { zone: false, .. } => {
            Some(("sqlx::types::chrono::NaiveDateTime".into(), "chrono"))
        }
        Type::Timestamp { zone: true, .. } => Some((
            "sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>".into(),
            "chrono",
        )),
        Type::Native { name, .. } => match name.as_str() {
            "interval" => plain("sqlx::postgres::types::PgInterval"),
            "money" => plain("sqlx::postgres::types::PgMoney"),
            "oid" => plain("sqlx::postgres::types::Oid"),
            "name" => plain("String"),
            "char" => plain("i8"),
            "inet" | "cidr" => Some(("sqlx::types::ipnetwork::IpNetwork".into(), "ipnetwork")),
            "macaddr" => Some(("sqlx::types::mac_address::MacAddress".into(), "mac_address")),
            "bit" | "varbit" => Some(("sqlx::types::BitVec".into(), "bit-vec")),
            "int4range" => range("i32", ""),
            "int8range" => range("i64", ""),
            "numrange" => range("sqlx::types::Decimal", "rust_decimal"),
            "daterange" => range("sqlx::types::chrono::NaiveDate", "chrono"),
            "tsrange" => range("sqlx::types::chrono::NaiveDateTime", "chrono"),
            "tstzrange" => range(
                "sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>",
                "chrono",
            ),
            _ => None,
        },
        Type::Named { name, .. } => match (schema.find_domain(name), schema.find_enum(name)) {
            (Some(domain), _) => rust(schema, types, &domain.ty),
            (_, Some(_)) => plain(types.get(name)),
            _ if name.name == "citext" => plain("String"),
            _ => None,
        },
        _ => None,
    }
}

/// The columns that a struct has.
fn known<'a>(
    schema: &'a Schema,
    types: &'a Types,
    t: &'a Table,
) -> impl Iterator<Item = (&'a Column, String)> {
    t.columns.iter().filter_map(|c| {
        let (ty, _) = rust(schema, types, &c.ty)?;
        Some((
            c,
            if c.nullable {
                format!("Option<{ty}>")
            } else {
                ty
            },
        ))
    })
}

pub fn rows(schema: &Schema, notes: &mut Vec<Limit>) -> String {
    let types = types(schema);
    let mut features = BTreeSet::new();
    let mut out = String::new();
    for e in &schema.enums {
        let name = types.get(&e.name);
        remark(&mut out, &e.comment, "///");
        out += "#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, sqlx::Type)]\n";
        let in_database = match e.name.is_public() {
            true => e.name.name.clone(),
            false => format!("{}.{}", e.name.schema, e.name.name),
        };
        let _ = writeln!(
            out,
            "#[sqlx(type_name = {})]\npub enum {name} {{",
            string(&in_database)
        );
        let mut taken = Taken::new("Self");
        for value in &e.values {
            let variant = pascal(value);
            let variant = taken.take([variant.clone(), format!("{variant}_")]);
            if variant != *value {
                let _ = writeln!(out, "    #[sqlx(rename = {})]", string(value));
            }
            let _ = writeln!(out, "    {variant},");
        }
        out += "}\n\n";
    }
    for t in &schema.tables {
        let fields = fields(t);
        remark(&mut out, &t.comment, "///");
        let _ = writeln!(
            out,
            "#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]\npub struct {} {{",
            types.get(&t.name)
        );
        for c in &t.columns {
            let Some((ty, feature)) = rust(schema, &types, &c.ty) else {
                notes.push(Limit {
                    kind: "column".into(),
                    table: Some(t.name.to_string()),
                    name: c.name.clone(),
                    message: "has a type that sqlx has none for, so it is left out".into(),
                });
                continue;
            };
            features.insert(feature);
            remark(&mut out, &c.comment, "    ///");
            let field = fields.get(&c.name);
            if field != c.name {
                let _ = writeln!(out, "    #[sqlx(rename = {})]", string(&c.name));
            }
            let ty = if c.nullable {
                format!("Option<{ty}>")
            } else {
                ty
            };
            let _ = writeln!(out, "    pub {field}: {ty},");
        }
        out += "}\n\n";
    }
    features.remove("");
    let mut all = vec!["\"postgres\"".to_string()];
    all.extend(features.iter().map(|f| string(f)));
    format!(
        "// It needs these features of sqlx, and one for a runtime: {}\n\n{}\n",
        all.join(", "),
        out.trim_end()
    )
}

/// How a field is given to a function: small things as they are.
fn argument(ty: &str, name: &str) -> (String, String) {
    match ty {
        "String" => (format!("{name}: &str"), name.into()),
        "Vec<u8>" => (format!("{name}: &[u8]"), name.into()),
        _ => (format!("{name}: &{ty}"), name.into()),
    }
}

pub fn queries(schema: &Schema) -> String {
    let types = types(schema);
    let mut taken = Taken::new(WORDS);
    let mut out = String::from(
        "// Written once by drain, and yours from now on: change it as you like, drain does not write over it.\n\
         // The types are in the file beside it, which drain makes new.\n\n\
         use super::schema::*;\nuse sqlx::{PgExecutor, Result};\n",
    );
    for t in &schema.tables {
        let fields = fields(t);
        let table = match t.name.is_public() {
            true => text::quote(&t.name.name),
            false => format!(
                "{}.{}",
                text::quote(&t.name.schema),
                text::quote(&t.name.name)
            ),
        };
        let class = types.get(&t.name);
        let word = taken.take([snake(class)]);
        let columns: Vec<(&Column, String)> = known(schema, &types, t).collect();
        // The database gives these.
        let given = |c: &Column| c.computed.is_none() && c.auto.is_none();
        let own: Vec<&Column> = columns
            .iter()
            .map(|(c, _)| *c)
            .filter(|c| given(c))
            .collect();
        let bind = |c: &&Column| format!("        .bind(&row.{})\n", fields.get(&c.name));
        if columns.is_empty() {
            continue;
        }

        let key: Option<Vec<&(&Column, String)>> = t.primary_key.as_ref().and_then(|k| {
            let found = |name: &String| columns.iter().find(|(c, _)| c.name == *name);
            k.columns.iter().map(found).collect()
        });
        let find = |from: usize| {
            let all = key.iter().flatten().enumerate();
            let all: Vec<String> = all
                .map(|(i, (c, _))| format!("{} = ${}", text::quote(&c.name), i + from))
                .collect();
            all.join(" AND ")
        };
        let arguments: Vec<(String, String)> = key
            .iter()
            .flatten()
            .map(|(c, ty)| match ty.as_str() {
                "i16" | "i32" | "i64" | "bool" | "sqlx::types::Uuid" => (
                    format!("{}: {ty}", fields.get(&c.name)),
                    fields.get(&c.name).into(),
                ),
                _ => argument(ty, fields.get(&c.name)),
            })
            .collect();
        let parameters: String = arguments.iter().map(|(a, _)| format!(", {a}")).collect();
        let binds: String = arguments
            .iter()
            .map(|(_, b)| format!("        .bind({b})\n"))
            .collect();

        if key.is_some() {
            let _ = write!(
                out,
                "\npub async fn get_{word}(db: impl PgExecutor<'_>{parameters}) -> Result<Option<{class}>> {{\n    \
                 sqlx::query_as({})\n{binds}        .fetch_optional(db)\n        .await\n}}\n",
                raw(&format!("SELECT * FROM {table} WHERE {}", find(1)))
            );
        }
        let (names, numbers): (Vec<String>, Vec<String>) = own
            .iter()
            .enumerate()
            .map(|(i, c)| (text::quote(&c.name), format!("${}", i + 1)))
            .unzip();
        let values = match own.is_empty() {
            true => "DEFAULT VALUES".into(),
            false => format!("({}) VALUES ({})", names.join(", "), numbers.join(", ")),
        };
        let row = if own.is_empty() { "_row" } else { "row" };
        let _ = write!(
            out,
            "\n/// What the database counts or computes is not taken from `row`, but is in the result.\n\
             pub async fn insert_{word}(db: impl PgExecutor<'_>, {row}: &{class}) -> Result<{class}> {{\n    \
             sqlx::query_as({})\n{}        .fetch_one(db)\n        .await\n}}\n",
            raw(&format!("INSERT INTO {table} {values} RETURNING *")),
            own.iter().map(bind).collect::<String>()
        );
        let Some(key) = &key else {
            continue;
        };
        let keys: Vec<&Column> = key.iter().map(|(c, _)| *c).collect();
        let rest: Vec<&Column> = own
            .iter()
            .copied()
            .filter(|c| !keys.iter().any(|k| k.name == c.name))
            .collect();
        if !rest.is_empty() {
            let set: Vec<String> = rest
                .iter()
                .enumerate()
                .map(|(i, c)| format!("{} = ${}", text::quote(&c.name), i + 1 + keys.len()))
                .collect();
            let _ = write!(
                out,
                "\n/// Whether there was such a row.\n\
                 pub async fn update_{word}(db: impl PgExecutor<'_>, row: &{class}) -> Result<bool> {{\n    \
                 let done = sqlx::query({})\n{}        .execute(db)\n        .await?;\n    Ok(done.rows_affected() > 0)\n}}\n",
                raw(&format!(
                    "UPDATE {table} SET {} WHERE {}",
                    set.join(", "),
                    find(1)
                )),
                keys.iter()
                    .copied()
                    .chain(rest.iter().copied())
                    .map(|c| bind(&c))
                    .collect::<String>()
            );
        }
        let _ = write!(
            out,
            "\n/// Whether there was such a row.\n\
             pub async fn delete_{word}(db: impl PgExecutor<'_>{parameters}) -> Result<bool> {{\n    \
             let done = sqlx::query({})\n{binds}        .execute(db)\n        .await?;\n    Ok(done.rows_affected() > 0)\n}}\n",
            raw(&format!("DELETE FROM {table} WHERE {}", find(1)))
        );
    }
    out
}

/// SQL with its quotes as they are.
fn raw(sql: &str) -> String {
    match sql.contains(['"', '\\']) {
        false => format!("\"{sql}\""),
        true => {
            let mut marks = String::from("#");
            while sql.contains(&format!("\"{marks}")) {
                marks.push('#');
            }
            format!("r{marks}\"{sql}\"{marks}")
        }
    }
}
