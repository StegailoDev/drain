//! Some tables of a schema, with what they need, and nothing else.

use super::Archive;
use super::data::{Role, Sequence, Table as Rows};
use crate::error::{Result, bail, err};
use crate::schema::sql::{EARLY, mentioned, name_of, value_sql};
use crate::schema::text::{self, quote};
use crate::schema::*;
use crate::settings::Settings;

pub struct Part {
    pub schema: Schema,
    /// What these tables have in the whole schema, but not here.
    pub left_out: Vec<String>,
}

/// Whether `name` is meant by `pattern`, in which `*` is any text and `?` a letter.
fn matches(pattern: &str, name: &str) -> bool {
    let (pattern, name): (Vec<char>, Vec<char>) =
        (pattern.chars().collect(), name.chars().collect());
    let (mut p, mut n) = (0, 0);
    // Where to go on if the last `*` has to take one more.
    let mut back = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                back = Some((p + 1, n + 1));
                p += 1;
            }
            Some(c) if *c == '?' || *c == name[n] => (p, n) = (p + 1, n + 1),
            _ => match back {
                Some((after, next)) => {
                    (p, n) = (after, next);
                    back = Some((after, next + 1));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// `items`, or `app.items`: without a schema, in any.
pub fn means(pattern: &str, name: &Name) -> bool {
    let halves = pattern.char_indices().filter(|(_, c)| *c == '.');
    let mut halves = halves.map(|(at, _)| (&pattern[..at], &pattern[at + 1..]));
    matches(pattern, &name.name)
        || halves.any(|(schema, table)| matches(schema, &name.schema) && matches(table, &name.name))
}

/// The tables that are `with` and not `without`. Each pattern has to mean something.
pub fn choose(all: &[Name], with: &[String], without: &[String]) -> Result<Vec<Name>> {
    if let Some(nothing) = with.iter().find(|p| !all.iter().any(|name| means(p, name))) {
        bail!(NotFound, "there is no table {nothing}");
    }
    let any = |patterns: &[String], name: &Name| patterns.iter().any(|p| means(p, name));
    let chosen = all.iter().filter(|name| with.is_empty() || any(with, name));
    Ok(chosen.filter(|name| !any(without, name)).cloned().collect())
}

/// The tables with all of their partitions.
pub fn with_partitions(schema: &Schema, names: &[Name], without: &[String]) -> Vec<Name> {
    let mut all = names.to_vec();
    let mut at = 0;
    while let Some(whole) = all.get(at).cloned() {
        for t in &schema.tables {
            if t.partition_of.as_ref().is_some_and(|(of, _)| *of == whole)
                && !all.contains(&t.name)
                && !without.iter().any(|p| means(p, &t.name))
            {
                all.push(t.name.clone());
            }
        }
        at += 1;
    }
    all
}

/// Whether the sequence is there, by itself or behind a column.
pub fn has_sequence(schema: &Schema, name: &Name) -> bool {
    let mut columns = schema.tables.iter().flat_map(|t| &t.columns);
    schema.sequences.iter().any(|s| s.name == *name)
        || columns.any(|c| c.auto.as_ref().is_some_and(|a| a.sequence == *name))
}

/// Takes what it is a part of into a table that will be alone.
fn alone(schema: &Schema, table: &Table, chosen: &[Name]) -> Table {
    let mut t = table.clone();
    if let Some((of, _)) = t
        .partition_of
        .clone()
        .filter(|(of, _)| !chosen.contains(of))
    {
        t.partition_of = None;
        let mut next = schema.table(&of);
        while let Some(whole) = next {
            if t.columns.is_empty() {
                t.columns = whole.columns.clone();
                // That counts for all partitions.
                t.columns.iter_mut().for_each(|c| c.auto = None);
            }
            let named = |k: &Key, name: String| Key { name, ..k.clone() };
            if t.primary_key.is_none() {
                let name = default_name(&t.name.name, &[] as &[&str], "pkey");
                t.primary_key = whole.primary_key.as_ref().map(|k| named(k, name));
            }
            for k in &whole.uniques {
                let name = default_name(&t.name.name, &k.columns, "key");
                if !t.uniques.iter().any(|o| o.name == name) {
                    t.uniques.push(named(k, name));
                }
            }
            for i in &whole.indexes {
                let name = i.usual_name(&t.name.name);
                if !t.indexes.iter().any(|o| o.name == name) {
                    t.indexes.push(Index { name, ..i.clone() });
                }
            }
            for c in &whole.checks {
                if !t.checks.iter().any(|o| o.name == c.name) {
                    t.checks.push(c.clone());
                }
            }
            for k in &whole.foreign_keys {
                if !t.foreign_keys.iter().any(|o| o.name == k.name) {
                    t.foreign_keys.push(k.clone());
                }
            }
            next = whole
                .partition_of
                .as_ref()
                .and_then(|(of, _)| schema.table(of));
        }
    }
    let gone: Vec<Name> = t
        .inherits
        .iter()
        .filter(|p| !chosen.contains(p))
        .cloned()
        .collect();
    t.inherits.retain(|p| chosen.contains(p));
    let mut above = Vec::new();
    for parent in gone.iter().filter_map(|p| schema.table(p)) {
        let parent = alone(schema, parent, chosen);
        for c in parent.columns {
            if t.column(&c.name).is_none() && !above.iter().any(|o: &Column| o.name == c.name) {
                above.push(Column { auto: None, ..c });
            }
        }
        for c in parent.checks {
            if !c.no_inherit && !t.checks.iter().any(|o| o.name == c.name) {
                t.checks.push(c);
            }
        }
    }
    above.append(&mut t.columns);
    t.columns = above;
    t
}

/// Names of functions that an expression calls.
fn called(sql: &str) -> Vec<String> {
    let tokens = text::solid(sql);
    let pairs = tokens.windows(2).filter(|t| t[1].text == "(");
    pairs.filter_map(|t| t[0].name()).collect()
}

/// Leaves only these columns, and what needs no others.
fn narrow(t: &mut Table, columns: &[String], left_out: &mut Vec<String>) -> Result<()> {
    if let Some(missing) = columns.iter().find(|c| t.column(c).is_none()) {
        bail!(NotFound, "{} has no column {missing}", t.name);
    }
    let gone: Vec<String> = t
        .columns
        .iter()
        .map(|c| c.name.clone())
        .filter(|c| !columns.contains(c))
        .collect();
    t.columns.retain(|c| columns.contains(&c.name));
    let uses = |sql: &str| text::names(sql).into_iter().find(|n| gone.contains(n));
    for c in &t.columns {
        if let Some(computed) = &c.computed
            && let Some(other) = uses(&computed.expression)
        {
            bail!(
                Usage,
                "{} is computed from {other}, so that column is needed too",
                c.name
            );
        }
    }
    let on = t.name.clone();
    let mut drop =
        |what: String| left_out.push(format!("{what} of {on}, which needs other columns"));
    let has = |list: &[String]| list.iter().all(|c| !gone.contains(c));
    if t.primary_key
        .as_ref()
        .is_some_and(|k| !has(&k.columns) || !has(&k.include))
    {
        t.primary_key = None;
        drop("the primary key".into());
    }
    let mut keep = |fine: bool, what: &str, name: &str| {
        if !fine {
            drop(format!("{what} {name}"));
        }
        fine
    };
    t.uniques.retain(|k| {
        keep(
            has(&k.columns) && has(&k.include),
            "the constraint",
            &k.name,
        )
    });
    t.checks
        .retain(|c| keep(uses(&c.expression).is_none(), "the constraint", &c.name));
    t.constraints
        .retain(|c| keep(uses(&c.definition).is_none(), "the constraint", &c.name));
    t.foreign_keys
        .retain(|k| keep(has(&k.columns), "the constraint", &k.name));
    t.indexes.retain(|i| {
        let of_parts = i.parts.iter().all(|p| match &p.of {
            IndexOf::Column(name) => !gone.contains(name),
            IndexOf::Expression(sql) => uses(sql).is_none(),
        });
        let predicate = i.predicate.as_deref().is_none_or(|sql| uses(sql).is_none());
        keep(
            of_parts && predicate && has(&i.include),
            "the index",
            &i.name,
        )
    });
    Ok(())
}

/// Everything in a table that may name something else.
fn expressions(t: &Table) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for c in &t.columns {
        all.extend(c.default.as_ref().map(value_sql));
        all.extend(c.computed.as_ref().map(|x| x.expression.clone()));
        all.extend(c.collation.as_ref().map(quoted));
    }
    all.extend(t.checks.iter().map(|c| c.expression.clone()));
    all.extend(t.constraints.iter().map(|c| c.definition.clone()));
    all.extend(t.partition_by.clone());
    for i in &t.indexes {
        all.extend(i.predicate.clone());
        for p in &i.parts {
            all.extend(p.class.clone());
            all.extend(p.collation.as_ref().map(quoted));
            if let IndexOf::Expression(sql) = &p.of {
                all.push(sql.clone());
            }
        }
    }
    all
}

fn quoted(name: &Name) -> String {
    format!("{}.{}", quote(&name.schema), quote(&name.name))
}

/// The schema with only these tables. With `columns`, there is one table.
pub fn of_schema(schema: &Schema, names: &[Name], columns: Option<&[String]>) -> Result<Part> {
    let mut left_out = Vec::new();
    let mut out = Schema {
        extensions: schema.extensions.clone(),
        ..Schema::default()
    };
    for table in schema.tables.iter().filter(|t| names.contains(&t.name)) {
        let mut t = alone(schema, table, names);
        // A partition has the columns of the whole.
        if let Some(columns) = columns.filter(|_| t.partition_of.is_none()) {
            narrow(&mut t, columns, &mut left_out)?;
        }
        for c in &t.columns {
            let Some(of) = name_in(&c.ty).filter(|of| !names.contains(of)) else {
                continue;
            };
            if schema.table(&of).is_some() || schema.views.iter().any(|v| v.name == of) {
                let e = err!(
                    Usage,
                    "{}.{} has rows of {of} as its values",
                    t.name,
                    c.name
                );
                return Err(e.with_hint("choose that table too, or leave out the column"));
            }
        }
        let on = t.name.clone();
        t.foreign_keys.retain(|k| {
            let fine = names.contains(&k.table);
            if !fine {
                left_out.push(format!(
                    "the constraint {} of {on}, which refers to {}",
                    k.name, k.table
                ));
            }
            fine
        });
        // They are written as SQL if the model cannot say all of it.
        t.constraints.retain(|c| {
            let fine = !c.definition.starts_with("FOREIGN KEY")
                || mentioned(&c.definition).iter().any(|n| names.contains(n));
            if !fine {
                left_out.push(format!("the constraint {} of {on}", c.name));
            }
            fine
        });
        out.tables.push(t);
    }
    for t in schema.triggers.iter().filter(|t| names.contains(&t.on)) {
        left_out.push(format!("the trigger {} of {}", t.name, t.on));
    }
    for o in schema
        .other
        .iter()
        .filter(|o| !EARLY.contains(&o.kind.as_str()))
    {
        if mentioned(&o.definition).iter().any(|n| names.contains(n)) {
            left_out.push(format!("the {} {}", o.kind.replace('_', " "), o.name));
        }
    }

    // What the tables need, what that needs, and so on.
    let types = |t: &Table| {
        t.columns
            .iter()
            .filter_map(|c| name_in(&c.ty))
            .collect::<Vec<_>>()
    };
    let mut next: Vec<String> = out.tables.iter().flat_map(expressions).collect();
    next.extend(out.tables.iter().flat_map(types).map(|n| quoted(&n)));
    while let Some(sql) = next.pop() {
        let (named, called) = (mentioned(&sql), called(&sql));
        for e in schema.enums.iter().filter(|e| named.contains(&e.name)) {
            if !out.enums.contains(e) {
                out.enums.push(e.clone());
            }
        }
        for d in schema.domains.iter().filter(|d| named.contains(&d.name)) {
            if !out.domains.contains(d) {
                out.domains.push(d.clone());
                next.extend(name_in(&d.ty).iter().map(quoted));
                next.extend(d.default.as_ref().map(value_sql));
                next.extend(d.collation.as_ref().map(quoted));
                next.extend(d.checks.iter().map(|c| c.expression.clone()));
            }
        }
        for f in schema
            .functions
            .iter()
            .filter(|f| called.contains(&f.name.name))
        {
            if !out.functions.contains(f) {
                out.functions.push(f.clone());
                next.push(f.definition.clone());
            }
        }
        for o in schema
            .other
            .iter()
            .filter(|o| EARLY.contains(&o.kind.as_str()))
        {
            let wanted = match o.kind.as_str() {
                "operator" => sql.contains("OPERATOR("),
                _ => name_of(&o.name).is_some_and(|n| named.contains(&n)),
            };
            if wanted && !out.other.contains(o) {
                out.other.push(o.clone());
                next.push(o.definition.clone());
            }
        }
        for s in &schema.sequences {
            let (short, long) = (text::quote(&s.name.name), quoted(&s.name));
            let meant = sql.contains(&long) || s.name.is_public() && sql.contains(&short);
            if meant && sql.contains("nextval(") && !out.sequences.contains(s) {
                let mut s = s.clone();
                s.owned_by = s.owned_by.filter(|(of, column)| {
                    out.table(of).is_some_and(|t| t.column(column).is_some())
                });
                out.sequences.push(s);
            }
        }
    }

    let used = out.tables.iter().map(|t| &t.name.schema);
    let used = used.chain(out.enums.iter().map(|x| &x.name.schema));
    let used = used.chain(out.domains.iter().map(|x| &x.name.schema));
    let used = used.chain(out.functions.iter().map(|x| &x.name.schema));
    let used = used.chain(out.sequences.iter().map(|x| &x.name.schema));
    let mut used: Vec<String> = used
        .chain(out.extensions.iter().map(|x| &x.schema))
        .cloned()
        .collect();
    let autos = out
        .tables
        .iter()
        .flat_map(|t| &t.columns)
        .filter_map(|c| c.auto.as_ref());
    used.extend(autos.map(|a| a.sequence.schema.clone()));
    used.extend(
        out.other
            .iter()
            .filter_map(|o| Some(name_of(&o.name)?.schema)),
    );
    let spaces = schema
        .schemas
        .iter()
        .filter(|s| s.name != "public" && used.contains(&s.name));
    out.schemas = spaces.cloned().collect();
    out.sort();
    Ok(Part {
        schema: out,
        left_out,
    })
}

/// What to do with an archive, as the settings want it.
pub struct Plan {
    pub schema: Schema,
    /// Nothing was chosen, so it is all of it.
    pub whole: bool,
    /// Places in the index: tables, and their columns.
    pub tables: Vec<(usize, Vec<usize>)>,
    pub sequences: Vec<Sequence>,
    pub filled: Vec<Name>,
    pub left_out: Vec<String>,
}

impl Plan {
    /// Where the rows of a table go: sometimes into that of which it is a partition, as
    /// that knows best where each belongs.
    pub fn target<'a>(&self, table: &'a Rows) -> &'a Name {
        let through = table.through.as_ref();
        // It may have been taken out of its whole.
        let through = through.filter(|t| self.whole || self.schema.table(t).is_some());
        through.unwrap_or(&table.name)
    }
}

pub fn plan(archive: &Archive, settings: &Settings) -> Result<Plan> {
    let index = archive.index();
    let schema = Schema::parse(&archive.schema()?)?;
    let (with, without) = (&settings.tables, &settings.exclude_tables);
    let whole = with.is_empty() && without.is_empty();
    let places = |names: Option<&[Name]>, columns: Option<&[String]>| {
        let tables = index.tables.iter().enumerate();
        let wanted = tables.filter(|(_, t)| match names {
            Some(names) => t.role == Role::Rows && names.contains(&t.name),
            None => true,
        });
        let places = wanted.map(|(i, t)| {
            let all = t.columns.iter().enumerate();
            let all = all.filter(|(_, c)| columns.is_none_or(|list| list.contains(&c.name)));
            (i, all.map(|(at, _)| at).collect())
        });
        places.collect()
    };
    if whole {
        if !settings.columns.is_empty() {
            bail!(Usage, "say which table has these columns: table");
        }
        return Ok(Plan {
            tables: places(None, None),
            sequences: index.sequences.clone(),
            filled: index.filled.clone(),
            left_out: Vec::new(),
            schema,
            whole,
        });
    }
    let all: Vec<Name> = schema.tables.iter().map(|t| t.name.clone()).collect();
    let names = choose(&all, with, without)?;
    let columns = Some(&settings.columns[..]).filter(|c| !c.is_empty());
    if columns.is_some() && names.len() != 1 {
        bail!(
            Usage,
            "column is for one table, and {} are chosen",
            names.len()
        );
    }
    let names = with_partitions(&schema, &names, without);
    let part = of_schema(&schema, &names, columns)?;
    let sequences = index.sequences.iter();
    let sequences = sequences.filter(|s| has_sequence(&part.schema, &s.name));
    Ok(Plan {
        tables: places(Some(&names), columns),
        sequences: sequences.cloned().collect(),
        filled: Vec::new(),
        left_out: part.left_out,
        schema: part.schema,
        whole,
    })
}

/// The name of a type that is not PostgreSQL's own.
fn name_in(ty: &Type) -> Option<Name> {
    match ty.element() {
        Type::Named { name, .. } => Some(name.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        for (pattern, name, fits) in [
            ("items", "public.items", true),
            ("items", "app.items", true),
            ("app.items", "app.items", true),
            ("app.items", "public.items", false),
            ("it*", "app.items", true),
            ("*.it?ms", "app.items", true),
            ("*ms*", "app.items", true),
            ("item", "app.items", false),
            ("Items", "app.items", false),
            ("a.b", "x.a.b", true),
            ("*x", "app.axbx", true),
        ] {
            let (schema, table) = name.split_once('.').unwrap();
            assert_eq!(
                means(pattern, &Name::new(schema, table)),
                fits,
                "{pattern} {name}"
            );
        }
        let all = [Name::public("a"), Name::public("b"), Name::new("x", "a")];
        let choose = |with: &[&str], without: &[&str]| {
            let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            choose(&all, &list(with), &list(without))
        };
        assert_eq!(choose(&["a"], &["x.*"]).unwrap(), all[..1]);
        assert_eq!(choose(&[], &["a"]).unwrap(), all[1..2]);
        assert!(choose(&["a", "c"], &[]).is_err());
    }

    fn sample() -> Schema {
        let named = |name: &str, columns: &[(&str, Type)]| {
            let mut t = Table::new(Name::public(name));
            t.columns = columns
                .iter()
                .map(|(n, ty)| Column::new(*n, ty.clone()))
                .collect();
            t
        };
        let mood = Name::new("app", "mood");
        let mut items = named(
            "items",
            &[
                ("id", Type::Int),
                ("mood", Type::named(mood.clone())),
                ("n", Type::Int),
            ],
        );
        items.primary_key = Some(Key::new("items_pkey", vec!["id".into()]));
        items.columns[2].default = Some(Value::Sql("total(1)".into()));
        items.columns[2].computed = None;
        let mut orders = named("orders", &[("item", Type::Int)]);
        orders.foreign_keys.push(ForeignKey {
            name: "orders_item_fkey".into(),
            columns: vec!["item".into()],
            table: Name::public("items"),
            target: vec!["id".into()],
            on_delete: Action::NoAction,
            on_update: Action::NoAction,
            on_delete_columns: Vec::new(),
            match_full: false,
            timing: Timing::Immediate,
            not_valid: false,
            comment: None,
        });
        let mut whole = named("whole", &[("id", Type::Int)]);
        whole.primary_key = Some(Key::new("whole_pkey", vec!["id".into()]));
        whole.partition_by = Some("RANGE (id)".into());
        let mut part = Table::new(Name::public("part"));
        part.partition_of = Some((Name::public("whole"), "DEFAULT".into()));
        let function = |name: &str| Function {
            name: Name::public(name),
            arguments: "integer".into(),
            procedure: false,
            definition: format!("CREATE FUNCTION {name}(a integer) AS $$SELECT 1$$"),
            comment: None,
        };
        Schema {
            schemas: vec![
                Namespace {
                    name: "app".into(),
                    comment: None,
                },
                Namespace {
                    name: "other".into(),
                    comment: None,
                },
            ],
            enums: vec![Enum {
                name: mood,
                values: vec!["a".into()],
                comment: None,
            }],
            tables: vec![items, orders, whole, part],
            functions: vec![function("total"), function("unused")],
            ..Schema::default()
        }
    }

    #[test]
    fn takes_what_is_needed() {
        let s = sample();
        let part = of_schema(&s, &[Name::public("items")], None).unwrap();
        assert!(part.left_out.is_empty(), "{:?}", part.left_out);
        assert_eq!((part.schema.tables.len(), part.schema.enums.len()), (1, 1));
        assert_eq!(part.schema.functions.len(), 1);
        assert_eq!(part.schema.schemas.len(), 1);

        let orders = of_schema(&s, &[Name::public("orders")], None).unwrap();
        assert!(orders.schema.tables[0].foreign_keys.is_empty());
        assert_eq!(orders.left_out.len(), 1);
        let both = of_schema(&s, &[Name::public("orders"), Name::public("items")], None).unwrap();
        assert_eq!(
            both.schema
                .table(&Name::public("orders"))
                .unwrap()
                .foreign_keys
                .len(),
            1
        );
    }

    #[test]
    fn some_columns() {
        let s = sample();
        let columns =
            |list: &[&str]| -> Vec<String> { list.iter().map(|c| c.to_string()).collect() };
        let items = [Name::public("items")];
        let part = of_schema(&s, &items, Some(&columns(&["n"]))).unwrap();
        let table = &part.schema.tables[0];
        assert!(table.columns.len() == 1 && table.primary_key.is_none());
        assert!(part.schema.enums.is_empty() && part.left_out.len() == 1);
        assert!(of_schema(&s, &items, Some(&columns(&["id", "x"]))).is_err());
    }

    #[test]
    fn a_partition_alone() {
        let s = sample();
        let names = [Name::public("part")];
        let part = of_schema(&s, &names, None).unwrap();
        let table = &part.schema.tables[0];
        assert!(table.partition_of.is_none() && table.columns.len() == 1);
        assert_eq!(table.primary_key.as_ref().unwrap().name, "part_pkey");
        let whole = with_partitions(&s, &[Name::public("whole")], &[]);
        assert_eq!(whole.len(), 2);
        let whole = of_schema(&s, &whole, None).unwrap();
        assert!(
            whole
                .schema
                .table(&names[0])
                .unwrap()
                .partition_of
                .is_some()
        );
    }
}
