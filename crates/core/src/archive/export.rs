//! An archive as SQL for `psql`, so that nobody needs drain to restore it.

use super::Archive;
use super::data::{Role, Table};
use super::part::{Plan, plan};
use super::{text, work};
use crate::error::{Result, bail};
use crate::event::Ctx;
use crate::schema::sql::{for_psql, full};
use crate::schema::text::{literal, quote};
use crate::settings::Settings;
use std::io::Write;

/// Bytes of a large object in one row.
pub const PIECE: usize = 256 << 10;

/// Makes the large objects out of rows in `drain_pieces`.
pub fn put_objects() -> String {
    format!(
        "DO $$BEGIN\n\
         PERFORM pg_catalog.lo_create(object) FROM pg_temp.drain_pieces WHERE piece = 0;\n\
         PERFORM pg_catalog.lo_put(object, piece * {PIECE}::int8, data) FROM pg_temp.drain_pieces;\n\
         END$$;\n\
         TRUNCATE pg_temp.drain_pieces;\n"
    )
}

pub const PIECES: &str = "CREATE TEMP TABLE drain_pieces (object oid, piece int4, data bytea);\n";

/// What was written.
pub struct Written {
    pub tables: usize,
    pub rows: u64,
}

pub fn write(
    archive: &Archive,
    settings: &Settings,
    out: &mut dyn Write,
    ctx: &Ctx,
) -> Result<Written> {
    let plan = plan(archive, settings)?;
    for left in plan.left_out.iter().filter(|_| !settings.data_only) {
        ctx.warn(format!("not in the SQL: {left}"));
    }
    let index = archive.index();
    for missing in &index.missing {
        ctx.info(format!("the archive was made without {missing}"));
    }
    write!(
        out,
        "-- PostgreSQL {}, written by drain {}.\n\
         -- Into an empty database: psql -X --single-transaction -f FILE DATABASE\n\n\
         \\set ON_ERROR_STOP 1\n\
         SET client_encoding = 'UTF8';\n\
         SET standard_conforming_strings = on;\n\
         SET client_min_messages = warning;\n{}\n",
        index.server,
        env!("CARGO_PKG_VERSION"),
        text::SETTINGS
    )?;
    let steps = plan.schema.steps(&plan.filled);
    if !settings.data_only {
        out.write_all(for_psql(&steps.before).as_bytes())?;
    }
    let mut written = Written { tables: 0, rows: 0 };
    if !settings.schema_only {
        for (i, columns) in &plan.tables {
            let table = &index.tables[*i];
            write_rows(archive, &plan, table, columns, settings, out, ctx)?;
            if table.role != Role::Objects {
                written.tables += 1;
                written.rows += table.rows();
            }
        }
    }
    if !settings.data_only {
        out.write_all(b"\nSET search_path = public;\n")?;
        for statements in &steps.indexes {
            out.write_all(for_psql(statements).as_bytes())?;
        }
        out.write_all(for_psql(&steps.after).as_bytes())?;
    }
    if !settings.schema_only {
        out.write_all(b"\n")?;
        for s in &plan.sequences {
            let name = literal(&full(&s.name));
            writeln!(
                out,
                "SELECT pg_catalog.setval({name}, '{}', {});",
                s.last, s.called
            )?;
        }
        if settings.data_only {
            out.write_all(b"SET search_path = public;\n")?;
            let refresh = plan.filled.iter();
            let refresh = refresh.map(|v| format!("REFRESH MATERIALIZED VIEW {}", full(v)));
            out.write_all(for_psql(&refresh.collect::<Vec<_>>()).as_bytes())?;
        }
    }
    Ok(written)
}

fn write_rows(
    archive: &Archive,
    plan: &Plan,
    table: &Table,
    columns: &[usize],
    settings: &Settings,
    out: &mut dyn Write,
    ctx: &Ctx,
) -> Result<()> {
    let (index, objects) = (archive.index(), table.role == Role::Objects);
    let (encoding, data_only) = (&index.encoding, settings.data_only);
    if encoding.contains('\'') {
        bail!(Corrupt, "the archive has the encoding {encoding}");
    }
    if table.groups.is_empty() {
        return Ok(());
    }
    if objects && data_only {
        ctx.info("large objects are made again, which fails if they are there");
    }
    let list: Vec<String> = columns
        .iter()
        .map(|c| quote(&table.columns[*c].name))
        .collect();
    let list = match list.is_empty() {
        true => String::new(),
        false => format!(" ({})", list.join(", ")),
    };
    let copy = match objects {
        true => {
            out.write_all(b"\n")?;
            out.write_all(PIECES.as_bytes())?;
            "COPY pg_temp.drain_pieces FROM stdin;\n".to_string()
        }
        // Rows have the encoding of the database that they are from, and not that of names.
        false => {
            out.write_all(b"\n")?;
            let into = full(plan.target(table));
            format!("COPY {into}{list} FROM stdin WITH (ENCODING '{encoding}');\n")
        }
    };
    let oids = vec![0; index.types.len()];
    let prepare = |group| {
        let fetched = archive.data.fetch(group, columns)?;
        let values = archive.data.values(table, columns, &fetched, &oids)?;
        text::rows(&index.types, table, columns, &values, fetched.rows)
    };
    // Everything of a large table as one command; large objects in pieces.
    if !objects {
        out.write_all(copy.as_bytes())?;
    }
    work::in_order(
        settings.compress_threads,
        table.groups.iter(),
        prepare,
        |rows| {
            if objects {
                out.write_all(copy.as_bytes())?;
            }
            out.write_all(&rows)?;
            if objects {
                out.write_all(b"\\.\n")?;
                out.write_all(put_objects().as_bytes())?;
            }
            ctx.advance(rows.len())
        },
    )?;
    match objects {
        true => out.write_all(b"DROP TABLE pg_temp.drain_pieces;\n")?,
        false => out.write_all(b"\\.\n")?,
    }
    Ok(())
}
