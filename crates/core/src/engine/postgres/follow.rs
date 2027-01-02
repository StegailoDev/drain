//! The trigger that keeps both forms of a table in step.
//!
//! It runs before each write of a row. What a program has written says which form it
//! knows: that one is the source, and the other one is made from it. If a value of the
//! other form cannot be made, it stays empty, and the program does not notice. Whoever
//! removes that form later asks first.

use crate::migrate::moves::{How, Link, Misfit, OWN, aside};
use crate::migrate::plan::{Follow, Linked};
use crate::schema::sql::{full, type_sql};
use crate::schema::text::{self, literal, quote};
use crate::schema::{Name, Type};
use std::fmt::Write;

/// Set by drain for itself: what it writes has both forms already.
pub const QUIET: &str = "drain.quiet";

/// Triggers fire in the order of their names: one before all others, one behind them.
pub const FIRST: &str = "!drain_follow";
pub const LAST: &str = "~drain_follow";

pub fn function(table: &Name) -> Name {
    Name::new(&table.schema, aside(&format!("follow_{}", table.name)))
}

fn is_own(ty: &Type) -> bool {
    matches!(ty.element(), Type::Named { name, .. } if name.name.starts_with(OWN))
}

fn lists(ty: &Type) -> &'static str {
    if ty.is_list() { "[]" } else { "" }
}

/// An expression in the type of a column. Lists of words have to go through text.
pub fn cast(sql: &str, to: &Type) -> String {
    match is_own(to) {
        true => format!("(({sql})::text{})::{}", lists(to), type_sql(to)),
        false => format!("({sql})"),
    }
}

/// The same value in another type. `None` would be cut off, so it is none at all.
pub fn same(value: &str, from: &Type, to: &Type) -> String {
    if from == to {
        return value.into();
    }
    let named = |ty: &Type| matches!(ty.element(), Type::Named { .. });
    let to_sql = type_sql(to);
    if named(from) || named(to) {
        return format!("({value})::text{}::{to_sql}", lists(to));
    }
    match to {
        Type::VarChar(Some(n)) | Type::Char(Some(n)) => {
            format!("CASE WHEN char_length(({value})::text)<={n} THEN ({value})::{to_sql} END")
        }
        _ => format!("({value})::{to_sql}"),
    }
}

/// Whether a value is not one of the other form.
pub fn misfit(value: &str, m: &Misfit) -> String {
    let mut all = Vec::new();
    if m.nothing {
        all.push(format!("{value} IS NULL"));
    }
    if !m.words.is_empty() {
        let words: Vec<String> = m.words.iter().map(|w| literal(w)).collect();
        all.push(format!("({value})::text IN ({})", words.join(", ")));
    }
    match all.is_empty() {
        true => "false".into(),
        false => format!("({})", all.join(" OR ")),
    }
}

type Names = [(String, String, Option<String>)];

/// The row in one of its forms, with what the other one has beside it.
fn row(record: &str, own: &Names, other: &Names) -> String {
    let mut list = Vec::new();
    let mut computed = Vec::new();
    for (name, now, formula) in own {
        match formula {
            // It is not there yet when triggers run.
            Some(sql) => computed.push(format!("({sql}) AS {}", quote(name))),
            None => list.push(format!("{record}.{} AS {}", quote(now), quote(name))),
        }
    }
    for (name, now, formula) in other {
        if formula.is_none() && !own.iter().any(|(n, ..)| n == name) {
            list.push(format!("{record}.{} AS {}", quote(now), quote(name)));
        }
    }
    let plain = format!("SELECT {}", list.join(", "));
    match computed.is_empty() {
        true => plain,
        false => format!(
            "SELECT drain_row.*, {} FROM ({plain}) drain_row",
            computed.join(", ")
        ),
    }
}

/// One value that is made from the others.
struct Made {
    /// The column that gets it.
    column: String,
    /// The value, over the row in the form that it comes from.
    sql: String,
    /// Which form that is.
    forward: bool,
    /// Columns in it, as they are called now.
    inputs: Vec<String>,
    /// One of them is only in the form that the value comes from.
    bound: bool,
    /// Both forms have a column for it.
    pair: Option<String>,
    instead: Option<Misfit>,
    default: Option<String>,
}

fn made(f: &Follow, l: &Linked, forward: bool) -> Option<Made> {
    let Link {
        from,
        to,
        beside,
        up,
        down,
        ..
    } = &l.link;
    let (column, how, source, types) = match forward {
        true => (
            to.is_some().then(|| beside.clone()),
            up,
            from.clone(),
            (&l.from, &l.to),
        ),
        false => (
            from.clone(),
            down,
            to.as_ref().map(|_| beside.clone()),
            (&l.to, &l.from),
        ),
    };
    let (column, how, ty) = (column?, how.as_ref()?, types.1.as_ref()?);
    let (own, other) = match forward {
        true => (&f.from, &f.to),
        false => (&f.to, &f.from),
    };
    let called = match forward {
        true => from,
        false => to,
    };
    let (mut sql, mut inputs) = match how {
        How::Same => {
            let (name, was) = (called.as_ref()?, types.0.as_ref()?);
            (same(&quote(name), was, ty), vec![source.clone()?])
        }
        How::By(sql) => {
            let named = text::names(sql);
            let inputs = own.iter().filter(|(name, ..)| named.contains(name));
            (
                cast(sql, ty),
                inputs.map(|(_, now, _)| now.clone()).collect::<Vec<_>>(),
            )
        }
    };
    if let (true, Some(m), false, Some(name), Some(was)) =
        (forward, &l.link.misfit, l.link.stays(), called, types.0)
    {
        // Only some words need an answer, and all others stay.
        sql = format!(
            "CASE WHEN {} THEN {sql} ELSE {} END",
            misfit(&quote(name), m),
            same(&quote(name), was, ty)
        );
        inputs.extend(source.clone());
    }
    inputs.sort();
    inputs.dedup();
    inputs.retain(|i| *i != column);
    let bound = inputs
        .iter()
        .any(|i| !other.iter().any(|(_, now, _)| now == i));
    Some(Made {
        column,
        sql,
        forward,
        inputs,
        bound,
        pair: source,
        instead: l.link.misfit.clone().filter(|_| forward && l.link.stays()),
        default: l.default.clone().filter(|_| forward),
    })
}

/// Statements that make the trigger, or make it new.
pub fn statements(f: &Follow) -> Vec<String> {
    let mut all: Vec<Made> = Vec::new();
    for forward in [true, false] {
        all.extend(f.links.iter().filter_map(|l| {
            // What stays one column has no way back of its own.
            (forward || !l.link.stays())
                .then(|| made(f, l, forward))
                .flatten()
        }));
    }
    let as_table = quote(&f.table.name);
    let source = |m: &Made, record: &str| match m.forward {
        true => row(record, &f.from, &f.to),
        false => row(record, &f.to, &f.from),
    };
    let changed = |columns: &[String]| {
        let list: Vec<String> = columns
            .iter()
            .map(|c| format!("NEW.{0} IS DISTINCT FROM OLD.{0}", quote(c)))
            .collect();
        match list.is_empty() {
            true => "false".to_string(),
            false => format!("({})", list.join(" OR ")),
        }
    };
    let (mut declare, mut insert, mut update) = (String::new(), String::new(), String::new());
    let (mut again, mut side, mut work) = (String::new(), Vec::new(), String::new());
    for (i, m) in all.iter().enumerate() {
        let (flag, column) = (format!("drain_{i}"), quote(&m.column));
        let _ = writeln!(declare, "  {flag} boolean;");
        side.push(format!("coalesce({flag}, false)::int"));
        let _ = writeln!(
            again,
            "    {flag} := substr(current_setting('drain.side', true), {}, 1) = '1';",
            i + 1
        );
        let given = |columns: &[String]| {
            let list: Vec<String> = columns
                .iter()
                .map(|c| format!("NEW.{} IS NOT NULL", quote(c)))
                .collect();
            match list.is_empty() {
                true => "true".to_string(),
                false => format!("({})", list.join(" OR ")),
            }
        };
        let empty = format!("NEW.{column} IS NULL");
        if let Some(instead) = &m.instead {
            let _ = writeln!(
                insert,
                "    {flag} := {};",
                misfit(&format!("NEW.{column}"), instead)
            );
            let _ = writeln!(
                update,
                "    {flag} := {};",
                misfit(&format!("NEW.{column}"), instead)
            );
        } else {
            // A new row: a program fills the form that it knows.
            let on_insert = match (m.forward, &m.pair) {
                (false, Some(pair)) => format!("NEW.{} IS NOT NULL", quote(pair)),
                (false, None) if m.bound => given(&m.inputs),
                _ => empty.clone(),
            };
            let _ = writeln!(insert, "    {flag} := {on_insert};");
            let own = std::slice::from_ref(&m.column);
            let mut on_update = format!("NOT {} AND {}", changed(own), changed(&m.inputs));
            if !m.bound && !m.inputs.is_empty() {
                // All it comes from is in both forms. So it is only brought along as
                // long as nobody has given it another value.
                let _ = write!(
                    on_update,
                    " AND OLD.{column} IS NOT DISTINCT FROM (SELECT {} FROM ({}) AS {as_table})",
                    m.sql,
                    source(m, "OLD")
                );
            }
            if f.filling && m.forward {
                let _ = write!(on_update, " OR {empty}");
            }
            let _ = writeln!(update, "    {flag} := {on_update};");
        }
        let _ = write!(
            work,
            "  IF {flag} THEN\n    BEGIN\n      SELECT {} INTO NEW.{column} FROM ({}) AS {as_table};\n    \
             EXCEPTION WHEN data_exception OR cardinality_violation THEN NEW.{column} := NULL;\n    END;\n",
            m.sql,
            source(m, "NEW")
        );
        if let Some(default) = &m.default {
            let _ = writeln!(
                work,
                "    IF TG_OP = 'INSERT' AND {empty} THEN NEW.{column} := {default}; END IF;"
            );
        }
        work += "  END IF;\n";
    }
    for l in f.links.iter().filter(|_| f.filling) {
        if let (Some(sql), Some(ty)) = (&l.old_rows, &l.to) {
            let column = quote(&l.link.beside);
            let _ = write!(
                work,
                "  IF TG_OP = 'UPDATE' AND NEW.{column} IS NULL THEN\n    SELECT {} INTO NEW.{column} FROM ({}) AS {as_table};\n  END IF;\n",
                cast(sql, ty),
                row("NEW", &f.from, &f.to)
            );
        }
    }
    let side = match side.is_empty() {
        true => "''".to_string(),
        false => format!("concat({})", side.join(", ")),
    };
    let name = full(&function(&f.table));
    let body = format!(
        "\n#variable_conflict use_column\nDECLARE\n{declare}BEGIN\n  \
         IF current_setting('{QUIET}', true) = 'on' THEN RETURN NEW; END IF;\n  \
         IF TG_ARGV[0] = 'last' THEN\n{again}    NULL;\n  ELSIF TG_OP = 'INSERT' THEN\n{insert}    NULL;\n  \
         ELSE\n{update}    NULL;\n  END IF;\n  \
         IF TG_ARGV[0] = 'first' THEN PERFORM set_config('drain.side', {side}, true); END IF;\n\
         {work}  RETURN NEW;\nEND\n"
    );
    let table = full(&f.table);
    let regclass = literal(&table);
    let trigger = |name: &str, place: &str| {
        format!(
            "CREATE TRIGGER {} BEFORE INSERT OR UPDATE ON {table} FOR EACH ROW EXECUTE PROCEDURE {}({place})",
            quote(name),
            full(&function(&f.table))
        )
    };
    // Triggers of a person may change a value, and what depends on it has to follow.
    let others = format!(
        "EXISTS (SELECT 1 FROM pg_catalog.pg_trigger WHERE tgrelid={regclass}::pg_catalog.regclass AND NOT tgisinternal \
         AND tgtype & 3 = 3 AND tgname NOT IN ('{FIRST}', '{LAST}'))"
    );
    vec![
        format!(
            "CREATE OR REPLACE FUNCTION {name}() RETURNS trigger LANGUAGE plpgsql SET search_path = public AS {}",
            dollars(&body)
        ),
        format!("DROP TRIGGER IF EXISTS \"{FIRST}\" ON {table}"),
        format!("DROP TRIGGER IF EXISTS \"{LAST}\" ON {table}"),
        format!(
            "DO {}",
            dollars(&format!(
                "BEGIN IF {others} THEN EXECUTE {}; EXECUTE {}; ELSE EXECUTE {}; END IF; END",
                literal(&trigger(FIRST, "'first'")),
                literal(&trigger(LAST, "'last'")),
                literal(&trigger(FIRST, "'only'"))
            ))
        ),
    ]
}

/// A text between dollars that are not in it.
pub fn dollars(text: &str) -> String {
    let mut tag = "$drain$".to_string();
    let mut n = 0;
    while text.contains(&tag) {
        n += 1;
        tag = format!("$drain{n}$");
    }
    format!("{tag}{text}{tag}")
}

pub fn remove(table: &Name) -> Vec<String> {
    vec![
        format!("DROP TRIGGER IF EXISTS \"{FIRST}\" ON {}", full(table)),
        format!("DROP TRIGGER IF EXISTS \"{LAST}\" ON {}", full(table)),
        format!("DROP FUNCTION IF EXISTS {}()", full(&function(table))),
    ]
    .into_iter()
    .chain(super::log::remove(table))
    .collect()
}
