//! Reads the schema of a database out of its catalog: one script for `psql`, whose
//! answer has a line of JSON for every thing it has found.

use crate::engine::Found;
use crate::error::{Result, err};
use crate::schema::text::{self, catalog_type};
use crate::schema::*;
use serde_json::Value as Json;

/// Neither PostgreSQL's own schemas nor temporary ones.
const OWN: &str =
    "n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_(toast|temp)'";

/// No part of an extension.
fn free(class: &str, oid: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM pg_depend x WHERE x.classid='{class}'::regclass AND x.objid={oid} AND x.deptype='e')"
    )
}

/// A type as an object: what it is in the catalog, and what `format_type` says.
fn type_of(oid: &str, modifier: &str) -> String {
    format!(
        "(SELECT json_build_object('schema', bn.nspname, 'name', b.typname, 'list', b.oid<>t0.oid, \
         'text', format_type(b.oid, {modifier}), 'modified', {modifier}>=0) \
         FROM pg_type t0 JOIN pg_type b ON b.oid=coalesce((SELECT e.oid FROM pg_type e \
         WHERE e.oid=t0.typelem AND e.typarray=t0.oid), t0.oid) \
         JOIN pg_namespace bn ON bn.oid=b.typnamespace WHERE t0.oid={oid})"
    )
}

/// Names of columns in the order of an array of numbers.
fn columns_of(table: &str, numbers: &str) -> String {
    format!(
        "(SELECT json_agg(ca.attname ORDER BY cu.i) FROM unnest({numbers}) WITH ORDINALITY cu(k, i) \
         JOIN pg_attribute ca ON ca.attrelid={table} AND ca.attnum=cu.k)"
    )
}

fn collation(oid: &str) -> String {
    format!(
        "(SELECT json_build_array(ln.nspname, l.collname) FROM pg_collation l \
         JOIN pg_namespace ln ON ln.oid=l.collnamespace WHERE l.oid={oid})"
    )
}

/// Everything that drain asks. Each query has a kind, and rows that become objects.
fn queries(major: u32) -> Vec<(&'static str, String)> {
    // What only later versions know.
    let since = |version: u32, sql: &'static str, before: &'static str| {
        if major >= version { sql } else { before }
    };
    let of_class = free("pg_class", "c.oid");
    let of_type = free("pg_type", "t.oid");
    let of_function = free("pg_proc", "p.oid");
    let class = "pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace";
    let part = since(10, "c.relispartition", "false");
    let mut all = vec![
        (
            "schema",
            format!(
                "SELECT n.nspname AS name, obj_description(n.oid,'pg_namespace') AS comment FROM pg_namespace n WHERE {OWN} AND {}",
                free("pg_namespace", "n.oid")
            ),
        ),
        (
            "extension",
            "SELECT e.extname AS name, n.nspname AS schema FROM pg_extension e JOIN pg_namespace n ON n.oid=e.extnamespace WHERE e.extname<>'plpgsql'".into(),
        ),
        (
            "enum",
            format!(
                "SELECT n.nspname AS schema, t.typname AS name, obj_description(t.oid,'pg_type') AS comment, \
                 (SELECT json_agg(e.enumlabel ORDER BY e.enumsortorder) FROM pg_enum e WHERE e.enumtypid=t.oid) AS values \
                 FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace WHERE t.typtype='e' AND {OWN} AND {of_type}"
            ),
        ),
        (
            "domain",
            format!(
                "SELECT n.nspname AS schema, t.typname AS name, {} AS type, t.typnotnull AS required, \
                 pg_get_expr(t.typdefaultbin, 0, true) AS \"default\", obj_description(t.oid,'pg_type') AS comment, \
                 CASE WHEN t.typcollation<>(SELECT typcollation FROM pg_type WHERE oid=t.typbasetype) THEN {} END AS collation \
                 FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace WHERE t.typtype='d' AND {OWN} AND {of_type}",
                type_of("t.typbasetype", "t.typtypmod"),
                collation("t.typcollation")
            ),
        ),
        (
            "table",
            format!(
                "SELECT n.nspname AS schema, c.relname AS name, c.relpersistence='u' AS unlogged, \
                 (SELECT json_agg(o) FROM (SELECT unnest(c.reloptions) AS o UNION ALL \
                 SELECT 'toast.'||unnest(tc.reloptions) FROM pg_class tc WHERE tc.oid=c.reltoastrelid) os) AS options, \
                 obj_description(c.oid,'pg_class') AS comment, {} AS partition_by, {} AS bounds, \
                 (SELECT json_agg(json_build_array(pn.nspname, pc.relname) ORDER BY i.inhseqno) FROM pg_inherits i \
                 JOIN pg_class pc ON pc.oid=i.inhparent JOIN pg_namespace pn ON pn.oid=pc.relnamespace WHERE i.inhrelid=c.oid) AS parents \
                 FROM {class} WHERE c.relkind IN ('r','p') AND {OWN} AND {of_class}",
                since(10, "CASE WHEN c.relkind='p' THEN pg_get_partkeydef(c.oid) END", "NULL"),
                since(10, "CASE WHEN c.relispartition THEN pg_get_expr(c.relpartbound, c.oid, true) END", "NULL"),
            ),
        ),
        (
            "column",
            format!(
                "SELECT n.nspname AS schema, c.relname AS table, a.attname AS name, {} AS type, a.attnotnull AS required, \
                 pg_get_expr(d.adbin, d.adrelid, true) AS \"default\", {} AS identity, {} AS generated, \
                 CASE WHEN a.attcollation<>t.typcollation THEN {} END AS collation, col_description(c.oid, a.attnum) AS comment \
                 FROM {class} JOIN pg_attribute a ON a.attrelid=c.oid JOIN pg_type t ON t.oid=a.atttypid \
                 LEFT JOIN pg_attrdef d ON d.adrelid=c.oid AND d.adnum=a.attnum \
                 WHERE c.relkind IN ('r','p') AND a.attnum>0 AND NOT a.attisdropped AND a.attislocal AND NOT {part} AND {OWN} AND {of_class} \
                 ORDER BY 1, 2, a.attnum",
                type_of("a.atttypid", "a.atttypmod"),
                since(10, "a.attidentity", "''"),
                since(12, "a.attgenerated", "''"),
                collation("a.attcollation")
            ),
        ),
        (
            "constraint",
            format!(
                "SELECT n.nspname AS schema, coalesce(c.relname, t.typname) AS table, c.oid IS NULL AS on_domain, k.conname AS name, \
                 k.contype AS type, k.condeferrable AS deferrable, k.condeferred AS deferred, NOT k.convalidated AS not_valid, \
                 k.connoinherit AS no_inherit, {} AS columns, fn.nspname AS target_schema, f.relname AS target, {} AS target_columns, \
                 k.confupdtype AS on_update, k.confdeltype AS on_delete, k.confmatchtype='f' AS match_full, {} AS on_delete_columns, \
                 pg_get_constraintdef(k.oid, true) AS definition, pg_get_expr(k.conbin, coalesce(c.oid, 0), true) AS expression, {} AS nulls_equal, \
                 (SELECT json_agg(ia.attname ORDER BY ia.attnum) FROM pg_attribute ia WHERE ia.attrelid=k.conindid \
                 AND ia.attnum>{}) AS include, \
                 (SELECT ic.reloptions IS NOT NULL FROM pg_class ic WHERE ic.oid=k.conindid AND k.contype IN ('p','u')) AS has_options, \
                 {} AS special, obj_description(k.oid,'pg_constraint') AS comment \
                 FROM pg_constraint k LEFT JOIN pg_class c ON c.oid=k.conrelid LEFT JOIN pg_type t ON t.oid=k.contypid \
                 JOIN pg_namespace n ON n.oid=coalesce(c.relnamespace, t.typnamespace) \
                 LEFT JOIN pg_class f ON f.oid=k.confrelid LEFT JOIN pg_namespace fn ON fn.oid=f.relnamespace \
                 LEFT JOIN pg_index i ON i.indexrelid=k.conindid AND k.contype IN ('p','u') \
                 WHERE k.contype IN ('p','u','c','f','x') AND (c.oid IS NULL OR c.relkind IN ('r','p')) AND k.conislocal AND {} \
                 AND {OWN} AND ((c.oid IS NOT NULL AND {of_class}) OR (t.oid IS NOT NULL AND {of_type}))",
                columns_of("k.conrelid", "k.conkey"),
                columns_of("k.confrelid", "k.confkey"),
                match major >= 15 {
                    true => columns_of("k.conrelid", "k.confdelsetcols"),
                    false => "NULL".into(),
                },
                since(15, "i.indnullsnotdistinct", "false"),
                since(11, "i.indnkeyatts", "i.indnatts"),
                since(18, "k.conperiod OR NOT k.conenforced", "false"),
                since(11, "k.conparentid=0", "true"),
            ),
        ),
        (
            "index",
            format!(
                "SELECT n.nspname AS schema, c.relname AS table, ic.relname AS name, i.indisunique AS unique, {} AS nulls_equal, \
                 m.amname AS method, ic.reloptions AS options, pg_get_expr(i.indpred, i.indrelid, true) AS predicate, \
                 i.indisvalid OR ic.relkind='I' AS valid, obj_description(ic.oid,'pg_class') AS comment, \
                 (SELECT json_agg(json_build_object('text', pg_get_indexdef(ic.oid, s.k, true), 'column', ia.attname, \
                 'descending', i.indoption[s.k-1]&1=1, 'nulls_first', i.indoption[s.k-1]&2=2, \
                 'collation', CASE WHEN i.indcollation[s.k-1] NOT IN (0, coalesce(ia.attcollation, 100)) THEN {} END, \
                 'class', CASE WHEN NOT oc.opcdefault OR {} THEN (CASE WHEN pg_opclass_is_visible(oc.oid) THEN '' ELSE quote_ident(oc_n.nspname)||'.' END) \
                 ||quote_ident(oc.opcname)||coalesce({}, '') END) ORDER BY s.k) \
                 FROM generate_series(1, {}) s(k) JOIN pg_opclass oc ON oc.oid=i.indclass[s.k-1] JOIN pg_namespace oc_n ON oc_n.oid=oc.opcnamespace \
                 LEFT JOIN pg_attribute ia ON ia.attrelid=i.indrelid AND ia.attnum=i.indkey[s.k-1] AND ia.attnum<>0 \
                 LEFT JOIN pg_attribute ka ON ka.attrelid=ic.oid AND ka.attnum=s.k) AS parts, \
                 (SELECT json_agg(ia.attname ORDER BY s.k) FROM generate_series({}+1, i.indnatts) s(k) \
                 JOIN pg_attribute ia ON ia.attrelid=i.indrelid AND ia.attnum=i.indkey[s.k-1]) AS include \
                 FROM pg_index i JOIN pg_class ic ON ic.oid=i.indexrelid JOIN pg_class c ON c.oid=i.indrelid \
                 JOIN pg_namespace n ON n.oid=c.relnamespace JOIN pg_am m ON m.oid=ic.relam \
                 WHERE c.relkind IN ('r','p','m') AND {OWN} AND {of_class} AND NOT {} \
                 AND NOT EXISTS (SELECT 1 FROM pg_constraint k WHERE k.conindid=ic.oid AND k.contype IN ('p','u','x'))",
                since(15, "i.indnullsnotdistinct", "false"),
                collation("i.indcollation[s.k-1]"),
                since(13, "ka.attoptions IS NOT NULL", "false"),
                since(13, "'('||array_to_string(ka.attoptions, ', ')||')'", "NULL"),
                since(11, "i.indnkeyatts", "i.indnatts"),
                since(11, "i.indnkeyatts", "i.indnatts"),
                since(10, "ic.relispartition", "false"),
            ),
        ),
        (
            "view",
            format!(
                "SELECT n.nspname AS schema, c.relname AS name, c.relkind='m' AS materialized, pg_get_viewdef(c.oid, true) AS definition, \
                 c.reloptions AS options, obj_description(c.oid,'pg_class') AS comment \
                 FROM {class} WHERE c.relkind IN ('v','m') AND {OWN} AND {of_class}"
            ),
        ),
        (
            "function",
            format!(
                "SELECT n.nspname AS schema, p.proname AS name, pg_get_function_identity_arguments(p.oid) AS arguments, {} AS procedure, \
                 pg_get_functiondef(p.oid) AS definition, obj_description(p.oid,'pg_proc') AS comment \
                 FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace WHERE {} AND {OWN} AND {of_function} \
                 AND NOT EXISTS (SELECT 1 FROM pg_depend x WHERE x.classid='pg_proc'::regclass AND x.objid=p.oid AND x.deptype='i')",
                since(11, "p.prokind='p'", "false"),
                since(11, "p.prokind<>'a'", "NOT p.proisagg")
            ),
        ),
        (
            "trigger",
            format!(
                "SELECT n.nspname AS schema, c.relname AS table, g.tgname AS name, pg_get_triggerdef(g.oid, true) AS definition, \
                 g.tgenabled AS fires, obj_description(g.oid,'pg_trigger') AS comment \
                 FROM pg_trigger g JOIN pg_class c ON c.oid=g.tgrelid JOIN pg_namespace n ON n.oid=c.relnamespace \
                 WHERE NOT g.tgisinternal AND {} AND {OWN} AND {of_class} AND {}",
                since(13, "g.tgparentid=0", "true"),
                free("pg_trigger", "g.oid")
            ),
        ),
    ];
    all.push(("sequence", sequences(major, class, &of_class)));
    all.extend(others(major, class, &of_class, &of_type, &of_function));
    all.push(("left", left_out(major, class, &of_class, &of_type)));
    all
}

fn sequences(major: u32, class: &str, of_class: &str) -> String {
    let owner = "(SELECT json_build_array(tn.nspname, tc.relname, ta.attname, d.deptype='i') FROM pg_depend d \
        JOIN pg_class tc ON tc.oid=d.refobjid JOIN pg_namespace tn ON tn.oid=tc.relnamespace \
        JOIN pg_attribute ta ON ta.attrelid=d.refobjid AND ta.attnum=d.refobjsubid \
        WHERE d.classid='pg_class'::regclass AND d.objid=c.oid AND d.refclassid='pg_class'::regclass AND d.refobjsubid>0 \
        AND d.deptype IN ('a','i')) AS owner, obj_description(c.oid,'pg_class') AS comment";
    if major < 10 {
        // The rest is in the sequence itself, see `numbers`.
        return format!(
            "SELECT n.nspname AS schema, c.relname AS name, {owner}, \
             has_schema_privilege(n.oid, 'USAGE') AND has_table_privilege(c.oid, 'SELECT') AS readable \
             FROM {class} WHERE c.relkind='S' AND {OWN} AND {of_class}"
        );
    }
    format!(
        "SELECT n.nspname AS schema, c.relname AS name, {} AS type, s.seqstart AS start, s.seqincrement AS step, s.seqmin AS min, \
         s.seqmax AS max, s.seqcache AS cache, s.seqcycle AS cycle, {owner} \
         FROM pg_sequence s JOIN pg_class c ON c.oid=s.seqrelid JOIN pg_namespace n ON n.oid=c.relnamespace WHERE {OWN} AND {of_class}",
        type_of("s.seqtypid", "-1")
    )
}

/// What sequences are like in PostgreSQL 9.6, as far as they are in the answer.
pub fn numbers(answer: &str) -> Option<String> {
    let names = answer.lines().filter_map(|line| {
        let row: Json = serde_json::from_str(line.strip_prefix("sequence\t")?).ok()?;
        if !yes(&row, "readable") {
            return None;
        }
        let name = Name::new(string(&row, "schema"), string(&row, "name"));
        let (schema, table) = (text::quote(&name.schema), text::quote(&name.name));
        Some(format!(
            "SELECT 'numbers'||chr(9)||row_to_json(r) FROM (SELECT {} AS schema, {} AS name, start_value AS start, \
             increment_by AS step, min_value AS min, max_value AS max, cache_value AS cache, is_cycled AS cycle FROM {schema}.{table}) r;",
            text::literal(&name.schema),
            text::literal(&name.name)
        ))
    });
    let script = names.collect::<Vec<_>>().join("\n");
    (!script.is_empty()).then(|| format!("\\set ON_ERROR_STOP 1\n{script}"))
}

/// The options of a column. Servers since version 16 may keep a number of their own among them,
/// `pg_attver`: it is another one in every database, and setting it has no effect.
const OPTIONS: &str =
    "(SELECT string_agg(o, ', ') FROM unnest(a.attoptions) o WHERE o NOT LIKE 'pg\\_attver=%')";

/// What becomes SQL right away: each has a name, and its definition.
fn others(
    major: u32,
    class: &str,
    of_class: &str,
    of_type: &str,
    of_function: &str,
) -> Vec<(&'static str, String)> {
    let name = "n.nspname AS schema";
    let on = "(CASE WHEN n.nspname='public' THEN '' ELSE n.nspname||'.' END)||c.relname";
    let types = "pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace";
    let settings = |what: &str, condition: &str| {
        format!(
            "SELECT 'setting' AS kind, {on}||'.'||a.attname||' {what}' AS name, \
             format('ALTER TABLE %s ALTER COLUMN %I SET {}', c.oid::regclass, a.attname, {}) AS definition \
             FROM {class} JOIN pg_attribute a ON a.attrelid=c.oid JOIN pg_type t ON t.oid=a.atttypid \
             WHERE c.relkind IN ('r','p') AND a.attnum>0 AND NOT a.attisdropped AND a.attislocal AND {OWN} AND {of_class} AND {condition}",
            match what {
                "storage" => "STORAGE %s",
                "compression" => "COMPRESSION %s",
                "statistics" => "STATISTICS %s",
                _ => "(%s)",
            },
            match what {
                "storage" =>
                    "CASE a.attstorage WHEN 'p' THEN 'PLAIN' WHEN 'e' THEN 'EXTERNAL' WHEN 'm' THEN 'MAIN' ELSE 'EXTENDED' END",
                "compression" => "CASE a.attcompression WHEN 'l' THEN 'lz4' ELSE 'pglz' END",
                "statistics" => "a.attstattarget",
                _ => OPTIONS,
            }
        )
    };
    let mut all = vec![
        (
            "other",
            format!(
                "SELECT 'type' AS kind, {name}, t.typname AS name, format('CREATE TYPE %s AS (%s)', t.oid::regtype, \
                 (SELECT string_agg(format('%I %s', a.attname, format_type(a.atttypid, a.atttypmod)) \
                 ||coalesce((SELECT format(' COLLATE %I.%I', ln.nspname, l.collname) FROM pg_collation l JOIN pg_namespace ln ON ln.oid=l.collnamespace \
                 JOIN pg_type bt ON bt.oid=a.atttypid WHERE l.oid=a.attcollation AND l.oid<>bt.typcollation), ''), ', ' ORDER BY a.attnum) \
                 FROM pg_attribute a WHERE a.attrelid=t.typrelid AND a.attnum>0 AND NOT a.attisdropped)) AS definition \
                 FROM {types} JOIN pg_class c ON c.oid=t.typrelid WHERE t.typtype='c' AND c.relkind='c' AND {OWN} AND {of_type}"
            ),
        ),
        (
            "other",
            format!(
                "SELECT 'type' AS kind, {name}, t.typname AS name, format('CREATE TYPE %s AS RANGE (SUBTYPE = %s%s%s%s%s)', t.oid::regtype, \
                 format_type(r.rngsubtype, NULL), \
                 (SELECT ', SUBTYPE_OPCLASS = '||quote_ident(ocn.nspname)||'.'||quote_ident(oc.opcname) FROM pg_opclass oc \
                 JOIN pg_namespace ocn ON ocn.oid=oc.opcnamespace WHERE oc.oid=r.rngsubopc AND NOT oc.opcdefault), \
                 (SELECT ', COLLATION = '||quote_ident(ln.nspname)||'.'||quote_ident(l.collname) FROM pg_collation l \
                 JOIN pg_namespace ln ON ln.oid=l.collnamespace WHERE l.oid=r.rngcollation AND l.oid<>100), \
                 CASE WHEN r.rngsubdiff<>0 THEN ', SUBTYPE_DIFF = '||r.rngsubdiff::text END, {}) AS definition \
                 FROM pg_range r JOIN {types} ON t.oid=r.rngtypid WHERE {OWN} AND {of_type}",
                match major >= 14 {
                    // Not if it is called as PostgreSQL does it by itself.
                    true => {
                        "(SELECT ', MULTIRANGE_TYPE_NAME = '||r.rngmultitypid::regtype::text FROM pg_type m WHERE m.oid=r.rngmultitypid \
                         AND (m.typnamespace<>t.typnamespace OR m.typname::text<>CASE WHEN t.typname LIKE '%range%' \
                         THEN regexp_replace(t.typname, 'range', 'multirange') ELSE t.typname||'_multirange' END))"
                    }
                    false => "NULL",
                }
            ),
        ),
        (
            "other",
            format!(
                "SELECT 'aggregate' AS kind, (CASE WHEN n.nspname='public' THEN '' ELSE n.nspname||'.' END)||p.proname||'('|| \
                 pg_get_function_identity_arguments(p.oid)||')' AS name, format('CREATE AGGREGATE %I.%I(%s) (SFUNC = %s, STYPE = %s%s%s%s%s)', \
                 n.nspname, p.proname, CASE WHEN p.pronargs=0 THEN '*' ELSE pg_get_function_identity_arguments(p.oid) END, \
                 g.aggtransfn, format_type(g.aggtranstype, NULL), \
                 CASE WHEN g.aggfinalfn<>0 THEN ', FINALFUNC = '||g.aggfinalfn::text END, \
                 CASE WHEN g.aggcombinefn<>0 THEN ', COMBINEFUNC = '||g.aggcombinefn::text END, \
                 ', INITCOND = '||quote_literal(g.agginitval), \
                 CASE p.proparallel WHEN 's' THEN ', PARALLEL = SAFE' WHEN 'r' THEN ', PARALLEL = RESTRICTED' END) AS definition \
                 FROM pg_aggregate g JOIN pg_proc p ON p.oid=g.aggfnoid JOIN pg_namespace n ON n.oid=p.pronamespace \
                 WHERE g.aggkind='n' AND {OWN} AND {of_function}"
            ),
        ),
        (
            "other",
            format!(
                "SELECT 'policy' AS kind, o.polname||' on '||{on} AS name, format('CREATE POLICY %I ON %s%s FOR %s TO %s%s%s', o.polname, \
                 c.oid::regclass, {}, CASE o.polcmd WHEN 'r' THEN 'SELECT' WHEN 'a' THEN 'INSERT' WHEN 'w' THEN 'UPDATE' \
                 WHEN 'd' THEN 'DELETE' ELSE 'ALL' END, CASE WHEN o.polroles='{{0}}' THEN 'PUBLIC' ELSE \
                 (SELECT string_agg(quote_ident(r.rolname), ', ' ORDER BY r.rolname) FROM pg_roles r WHERE r.oid=ANY(o.polroles)) END, \
                 ' USING ('||pg_get_expr(o.polqual, o.polrelid, true)||')', ' WITH CHECK ('||pg_get_expr(o.polwithcheck, o.polrelid, true)||')') AS definition \
                 FROM pg_policy o JOIN pg_class c ON c.oid=o.polrelid JOIN pg_namespace n ON n.oid=c.relnamespace WHERE {OWN} AND {of_class}",
                match major >= 10 {
                    true => "CASE WHEN o.polpermissive THEN '' ELSE ' AS RESTRICTIVE' END",
                    false => "''",
                }
            ),
        ),
        (
            "other",
            format!(
                "SELECT 'setting' AS kind, {on}||' row security' AS name, concat_ws('; ', \
                 CASE WHEN c.relrowsecurity THEN format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', c.oid::regclass) END, \
                 CASE WHEN c.relforcerowsecurity THEN format('ALTER TABLE %s FORCE ROW LEVEL SECURITY', c.oid::regclass) END) AS definition \
                 FROM {class} WHERE (c.relrowsecurity OR c.relforcerowsecurity) AND {OWN} AND {of_class}"
            ),
        ),
        (
            "other",
            format!(
                "SELECT 'setting' AS kind, {on}||' replica identity' AS name, format('ALTER TABLE %s REPLICA IDENTITY %s', c.oid::regclass, \
                 CASE c.relreplident WHEN 'f' THEN 'FULL' WHEN 'n' THEN 'NOTHING' ELSE 'USING INDEX '||(SELECT quote_ident(ic.relname) \
                 FROM pg_index i JOIN pg_class ic ON ic.oid=i.indexrelid WHERE i.indrelid=c.oid AND i.indisreplident) END) AS definition \
                 FROM {class} WHERE c.relkind IN ('r','p') AND c.relreplident NOT IN ('d') AND {OWN} AND {of_class}"
            ),
        ),
        ("other", settings("storage", "a.attstorage<>t.typstorage")),
        (
            "other",
            settings("options", &format!("{OPTIONS} IS NOT NULL")),
        ),
        (
            "other",
            settings("statistics", "coalesce(a.attstattarget, -1)>=0"),
        ),
        (
            "other",
            format!(
                "SELECT 'rule' AS kind, r.rulename||' on '||{on} AS name, pg_get_ruledef(r.oid, true) AS definition \
                 FROM pg_rewrite r JOIN pg_class c ON c.oid=r.ev_class JOIN pg_namespace n ON n.oid=c.relnamespace \
                 WHERE r.rulename<>'_RETURN' AND {OWN} AND {of_class}"
            ),
        ),
        (
            "other",
            format!(
                "SELECT 'event_trigger' AS kind, e.evtname AS name, format('CREATE EVENT TRIGGER %I ON %s%s EXECUTE PROCEDURE %s()', e.evtname, e.evtevent, \
                 ' WHEN TAG IN ('||(SELECT string_agg(quote_literal(g), ', ') FROM unnest(e.evttags) g)||')', e.evtfoid::regproc) AS definition \
                 FROM pg_event_trigger e WHERE {}",
                free("pg_event_trigger", "e.oid")
            ),
        ),
        (
            "other",
            format!(
                "SELECT 'cast' AS kind, format_type(k.castsource, NULL)||' as '||format_type(k.casttarget, NULL) AS name, \
                 format('CREATE CAST (%s AS %s) %s%s', format_type(k.castsource, NULL), format_type(k.casttarget, NULL), \
                 CASE k.castmethod WHEN 'f' THEN 'WITH FUNCTION '||k.castfunc::regprocedure WHEN 'i' THEN 'WITH INOUT' ELSE 'WITHOUT FUNCTION' END, \
                 CASE k.castcontext WHEN 'a' THEN ' AS ASSIGNMENT' WHEN 'i' THEN ' AS IMPLICIT' END) AS definition \
                 FROM pg_cast k WHERE k.oid>=16384 AND {} AND NOT EXISTS (SELECT 1 FROM pg_depend x \
                 WHERE x.classid='pg_cast'::regclass AND x.objid=k.oid AND x.deptype='i')",
                free("pg_cast", "k.oid")
            ),
        ),
        (
            "other",
            format!(
                "SELECT 'operator' AS kind, {name}, o.oprname||'('||o.oprleft::regtype||','||o.oprright::regtype||')' AS name, \
                 format('CREATE OPERATOR %I.%s (PROCEDURE = %s%s%s%s%s%s%s%s%s)', n.nspname, o.oprname, o.oprcode, \
                 CASE WHEN o.oprleft<>0 THEN ', LEFTARG = '||o.oprleft::regtype END, CASE WHEN o.oprright<>0 THEN ', RIGHTARG = '||o.oprright::regtype END, \
                 (SELECT format(', COMMUTATOR = OPERATOR(%I.%s)', cn.nspname, x.oprname) FROM pg_operator x JOIN pg_namespace cn ON cn.oid=x.oprnamespace WHERE x.oid=o.oprcom), \
                 (SELECT format(', NEGATOR = OPERATOR(%I.%s)', cn.nspname, x.oprname) FROM pg_operator x JOIN pg_namespace cn ON cn.oid=x.oprnamespace WHERE x.oid=o.oprnegate), \
                 CASE WHEN o.oprrest<>0 THEN ', RESTRICT = '||o.oprrest::text END, CASE WHEN o.oprjoin<>0 THEN ', JOIN = '||o.oprjoin::text END, \
                 CASE WHEN o.oprcanhash THEN ', HASHES' END, CASE WHEN o.oprcanmerge THEN ', MERGES' END) AS definition \
                 FROM pg_operator o JOIN pg_namespace n ON n.oid=o.oprnamespace WHERE o.oprcode<>0 AND {OWN} AND {}",
                free("pg_operator", "o.oid")
            ),
        ),
        (
            "other",
            format!(
                "SELECT 'collation' AS kind, {name}, l.collname AS name, l.collname AS plain, to_jsonb(l) AS collation \
                 FROM pg_collation l JOIN pg_namespace n ON n.oid=l.collnamespace WHERE {OWN} AND {}",
                free("pg_collation", "l.oid")
            ),
        ),
    ];
    if major >= 10 {
        all.push((
            "other",
            format!(
                "SELECT 'statistics' AS kind, {name}, s.stxname AS name, pg_get_statisticsobjdef(s.oid) AS definition \
                 FROM pg_statistic_ext s JOIN pg_namespace n ON n.oid=s.stxnamespace WHERE {OWN} AND {}",
                free("pg_statistic_ext", "s.oid")
            ),
        ));
    }
    if major >= 14 {
        all.push(("other", settings("compression", "a.attcompression<>''")));
    }
    all
}

/// Kinds of things that are only counted and named, as they have no SQL here.
fn left_out(major: u32, class: &str, of_class: &str, of_type: &str) -> String {
    let named = |kind: &str, table: &str, name: &str, catalog: &str| {
        format!(
            "SELECT '{kind}', {name}::text FROM {table} WHERE z.oid>=16384 AND {}",
            free(catalog, "z.oid")
        )
    };
    let mut all = vec![
        format!(
            "SELECT 'foreign table', c.oid::regclass::text FROM {class} WHERE c.relkind='f' AND {OWN} AND {of_class}"
        ),
        format!(
            "SELECT 'type', t.oid::regtype::text FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace \
             WHERE t.typtype='b' AND NOT EXISTS (SELECT 1 FROM pg_type e WHERE e.typarray=t.oid) AND {OWN} AND {of_type}"
        ),
        format!(
            "SELECT 'ordered-set aggregate', g.aggfnoid::regprocedure::text FROM pg_aggregate g WHERE g.aggkind<>'n' AND g.aggfnoid>=16384 AND {}",
            free("pg_proc", "g.aggfnoid")
        ),
        named(
            "foreign data wrapper",
            "pg_foreign_data_wrapper z",
            "z.fdwname",
            "pg_foreign_data_wrapper",
        ),
        named(
            "foreign server",
            "pg_foreign_server z",
            "z.srvname",
            "pg_foreign_server",
        ),
        named("operator class", "pg_opclass z", "z.opcname", "pg_opclass"),
        named(
            "conversion",
            "pg_conversion z",
            "z.conname",
            "pg_conversion",
        ),
        named(
            "text search configuration",
            "pg_ts_config z",
            "z.cfgname",
            "pg_ts_config",
        ),
        named(
            "text search dictionary",
            "pg_ts_dict z",
            "z.dictname",
            "pg_ts_dict",
        ),
        named(
            "text search parser",
            "pg_ts_parser z",
            "z.prsname",
            "pg_ts_parser",
        ),
        named(
            "text search template",
            "pg_ts_template z",
            "z.tmplname",
            "pg_ts_template",
        ),
        named("language", "pg_language z", "z.lanname", "pg_language"),
        named(
            "transform",
            "pg_transform z",
            "z.trftype::regtype",
            "pg_transform",
        ),
        named("access method", "pg_am z", "z.amname", "pg_am"),
        format!(
            "SELECT 'rights of', c.oid::regclass::text FROM {class} WHERE c.relacl IS NOT NULL AND {OWN} AND {of_class} \
             AND c.relkind IN ('r','p','v','m','S') AND c.relacl::text<>format('{{%s=%s/%s}}', c.relowner::regrole, \
             CASE c.relkind WHEN 'S' THEN 'rwU' ELSE (SELECT substring(a::text from '=(.*)/') FROM unnest(acldefault('r', c.relowner)) a LIMIT 1) END, c.relowner::regrole)"
        ),
        format!(
            "SELECT 'rights of schema', n.nspname::text FROM pg_namespace n WHERE n.nspacl IS NOT NULL AND n.nspname<>'public' AND {OWN} AND {}",
            free("pg_namespace", "n.oid")
        ),
        format!(
            "SELECT 'rights of', p.oid::regprocedure::text FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace \
             WHERE p.proacl IS NOT NULL AND {OWN} AND {}",
            free("pg_proc", "p.oid")
        ),
        format!(
            "SELECT 'typed table', c.oid::regclass::text FROM {class} WHERE c.reloftype<>0 AND {OWN} AND {of_class}"
        ),
        format!(
            "SELECT 'tablespace of', c.oid::regclass::text FROM {class} WHERE c.reltablespace<>0 AND {OWN} AND {of_class}"
        ),
    ];
    if major >= 10 {
        all.push(named(
            "publication",
            "pg_publication z",
            "z.pubname",
            "pg_publication",
        ));
    }
    if major >= 12 {
        all.push(format!(
            "SELECT 'access method of', c.oid::regclass::text FROM {class} JOIN pg_am m ON m.oid=c.relam \
             WHERE c.relkind IN ('r','m') AND m.amname<>'heap' AND {OWN} AND {of_class}"
        ));
    }
    format!(
        "SELECT l.kind, l.name FROM ({}) l(kind, name)",
        all.join(" UNION ALL ")
    )
}

/// The script, which changes nothing and sees one moment.
pub fn script(major: u32) -> String {
    format!(
        "\\set ON_ERROR_STOP 1\nBEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;\n{}COMMIT;\n",
        questions(major)
    )
}

/// The same for within a transaction.
pub fn questions(major: u32) -> String {
    // Names outside of `public` are printed with their schema, and values always in the
    // same way.
    let mut script = String::from(
        "SET LOCAL search_path = public;\n\
         SET LOCAL client_encoding = 'UTF8';\n\
         SET LOCAL timezone = 'UTC';\n\
         SET LOCAL datestyle = 'ISO, YMD';\n\
         SET LOCAL intervalstyle = 'postgres';\n\
         SET LOCAL quote_all_identifiers = off;\n",
    );
    for (kind, query) in queries(major) {
        script += &format!("SELECT '{kind}'||chr(9)||row_to_json(r) FROM ({query}) r;\n");
    }
    script
}

fn string(row: &Json, key: &str) -> String {
    row[key].as_str().unwrap_or_default().into()
}

fn some(row: &Json, key: &str) -> Option<String> {
    row[key].as_str().map(str::to_string)
}

fn yes(row: &Json, key: &str) -> bool {
    row[key].as_bool().unwrap_or(false)
}

fn strings(row: &Json, key: &str) -> Vec<String> {
    let list = row[key].as_array().into_iter().flatten();
    list.filter_map(|x| x.as_str().map(str::to_string))
        .collect()
}

/// `["app", "items"]`
fn pair(value: &Json) -> Option<Name> {
    Some(Name::new(value[0].as_str()?, value[1].as_str()?))
}

fn type_from(value: &Json) -> Type {
    let (schema, name) = (string(value, "schema"), string(value, "name"));
    let shown = string(value, "text");
    let args = match name == "interval" {
        true => shown.strip_prefix("interval").map(|s| s.trim().to_string()),
        false if yes(value, "modified") => {
            let tokens = text::tokens(&shown);
            let open = tokens.iter().position(|t| t.text == "(");
            let before = open.map(|n| tokens[..n].iter().map(|t| t.text.len()).sum::<usize>());
            before.and_then(|at| {
                let len = text::enclosed(&shown[at..])?;
                Some(shown[at + 1..at + len - 1].to_string())
            })
        }
        false => None,
    };
    let args = args.filter(|a| !a.is_empty());
    let ty = match schema.as_str() {
        "pg_catalog" => catalog_type(&name, args.as_deref()),
        _ => Type::Named {
            name: Name::new(schema, name),
            args,
        },
    };
    if yes(value, "list") {
        Type::List(Box::new(ty))
    } else {
        ty
    }
}

/// The name in `nextval('app.items_id_seq'::regclass)`.
fn sequence_in(default: &str) -> Option<Name> {
    let literal = default
        .strip_prefix("nextval(")?
        .strip_suffix("::regclass)")?;
    let name = text::value_of(literal)?;
    let tokens = text::solid(&name);
    match &tokens[..] {
        [name] => Some(Name::public(name.name()?)),
        [schema, _, name] => Some(Name::new(schema.name()?, name.name()?)),
        _ => None,
    }
}

/// Leaves out what PostgreSQL takes by itself.
fn sequence_options(row: &Json, ty: &Type) -> SequenceOptions {
    let n = |key: &str| row[key].as_i64();
    let (low, high) = match ty {
        Type::SmallInt => (i64::from(i16::MIN), i64::from(i16::MAX)),
        Type::Int => (i64::from(i32::MIN), i64::from(i32::MAX)),
        _ => (i64::MIN, i64::MAX),
    };
    let step = n("step").unwrap_or(1);
    let (least, most) = if step > 0 { (1, high) } else { (low, -1) };
    // Those of version 9.6 and before have no type, and stay so after an upgrade.
    let min = n("min").filter(|n| *n != least && !(step < 0 && *n == -i64::MAX));
    let max = n("max").filter(|n| *n != most && !(step > 0 && *n == i64::MAX));
    let begin = if step > 0 {
        min.unwrap_or(least)
    } else {
        max.unwrap_or(most)
    };
    SequenceOptions {
        start: n("start").filter(|n| *n != begin),
        step: (step != 1).then_some(step),
        min,
        max,
        cache: n("cache").filter(|n| *n != 1),
        cycle: yes(row, "cycle"),
    }
}

fn action(row: &Json, key: &str) -> Action {
    match row[key].as_str() {
        Some("r") => Action::Restrict,
        Some("c") => Action::Cascade,
        Some("n") => Action::SetNull,
        Some("d") => Action::SetDefault,
        _ => Action::NoAction,
    }
}

fn timing(row: &Json) -> Timing {
    match (yes(row, "deferrable"), yes(row, "deferred")) {
        (true, true) => Timing::Deferred,
        (true, false) => Timing::Deferrable,
        _ => Timing::Immediate,
    }
}

/// SQL without what depends on the computer on which it was written.
fn statement(sql: &str) -> String {
    sql.replace("\r\n", "\n")
        .trim()
        .trim_end_matches(';')
        .trim_end()
        .to_string()
}

fn index(row: &Json) -> Index {
    let parts = row["parts"].as_array().into_iter().flatten();
    Index {
        name: string(row, "name"),
        unique: yes(row, "unique"),
        nulls_equal: yes(row, "nulls_equal"),
        method: string(row, "method"),
        parts: parts
            .map(|p| {
                let (descending, first) = (yes(p, "descending"), yes(p, "nulls_first"));
                IndexPart {
                    of: match some(p, "column") {
                        Some(name) => IndexOf::Column(name),
                        None => IndexOf::Expression(text::expression(&string(p, "text"))),
                    },
                    collation: pair(&p["collation"]),
                    class: some(p, "class"),
                    descending,
                    nulls_first: (first != descending).then_some(first),
                }
            })
            .collect(),
        include: strings(row, "include"),
        options: strings(row, "options"),
        predicate: some(row, "predicate").map(|sql| text::expression(&sql)),
        comment: some(row, "comment"),
    }
}

fn collation_sql(name: &Name, l: &Json) -> String {
    let text = |key: &str| l[key].as_str();
    let provider = match text("collprovider") {
        Some("i") => "icu",
        Some("b") => "builtin",
        _ => "libc",
    };
    let mut options = vec![format!("provider = {provider}")];
    // The column has had three names.
    match ["colllocale", "colliculocale"]
        .iter()
        .find_map(|key| text(key))
    {
        Some(locale) => options.push(format!("locale = {}", text::literal(locale))),
        None => {
            for (option, key) in [("lc_collate", "collcollate"), ("lc_ctype", "collctype")] {
                if let Some(value) = text(key) {
                    options.push(format!("{option} = {}", text::literal(value)));
                }
            }
        }
    }
    if let Some(rules) = text("collicurules") {
        options.push(format!("rules = {}", text::literal(rules)));
    }
    if l["collisdeterministic"] == false {
        options.push("deterministic = false".into());
    }
    let name = text::type_name(&Type::named(name.clone()));
    format!("CREATE COLLATION {name} ({})", options.join(", "))
}

/// Makes a schema of the answers.
pub fn read(answer: &str, major: u32) -> Result<Found> {
    let mut rows: Vec<(&str, Json)> = Vec::new();
    for line in answer.lines() {
        let Some((kind, json)) = line.split_once('\t') else {
            continue;
        };
        let row = serde_json::from_str(json)
            .map_err(|e| err!(Other, "cannot read the answer of psql about a {kind}: {e}"))?;
        rows.push((kind, row));
    }
    let of = |kind: &'static str| {
        rows.iter()
            .filter(move |(k, _)| *k == kind)
            .map(|(_, row)| row)
    };
    let name = |row: &Json| Name::new(string(row, "schema"), string(row, "name"));
    let table_name = |row: &Json| Name::new(string(row, "schema"), string(row, "table"));
    let mut found = Found::default();
    let s = &mut found.schema;

    for row in of("schema") {
        let (name, mut comment) = (string(row, "name"), some(row, "comment"));
        if name == "public" {
            comment = comment.filter(|c| c != "standard public schema");
            if comment.is_none() {
                continue;
            }
        }
        s.schemas.push(Namespace { name, comment });
    }
    for row in of("extension") {
        s.extensions.push(Extension {
            name: string(row, "name"),
            schema: string(row, "schema"),
        });
    }
    for row in of("enum") {
        s.enums.push(Enum {
            name: name(row),
            values: strings(row, "values"),
            comment: some(row, "comment"),
        });
    }
    for row in of("domain") {
        let ty = type_from(&row["type"]);
        s.domains.push(Domain {
            name: name(row),
            nullable: !yes(row, "required"),
            default: some(row, "default").and_then(|sql| text::default(&sql, &ty)),
            collation: pair(&row["collation"]),
            checks: Vec::new(),
            comment: some(row, "comment"),
            ty,
        });
    }
    for row in of("table") {
        let mut t = Table::new(name(row));
        t.unlogged = yes(row, "unlogged");
        t.options = strings(row, "options");
        t.comment = some(row, "comment");
        t.partition_by = some(row, "partition_by");
        let parents = row["parents"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(pair);
        let mut parents: Vec<Name> = parents.collect();
        match some(row, "bounds") {
            Some(rows) if !parents.is_empty() => t.partition_of = Some((parents.remove(0), rows)),
            _ => t.inherits = parents,
        }
        s.tables.push(t);
    }

    // Sequences, and whose they are.
    let mut counters: Vec<(Sequence, bool)> = Vec::new();
    for row in of("sequence") {
        let name = name(row);
        let numbers =
            of("numbers").find(|n| name == Name::new(string(n, "schema"), string(n, "name")));
        let ty = match &row["type"] {
            Json::Null => Type::BigInt,
            ty => type_from(ty),
        };
        if row["readable"] == false {
            let what =
                format!("where sequence {name} starts and ends, as this user may not read it");
            found.left_out.push(what);
        }
        let owner = &row["owner"];
        let owned_by = pair(owner).zip(owner[2].as_str().map(str::to_string));
        let sequence = Sequence {
            options: sequence_options(numbers.unwrap_or(row), &ty),
            name,
            ty,
            owned_by,
            comment: some(row, "comment"),
        };
        counters.push((sequence, owner[3] == true));
    }
    for row in of("column") {
        let on = table_name(row);
        let ty = type_from(&row["type"]);
        let mut c = Column::new(string(row, "name"), ty);
        c.nullable = !yes(row, "required");
        c.collation = pair(&row["collation"]);
        c.comment = some(row, "comment");
        let default = some(row, "default");
        let identity = match row["identity"].as_str() {
            Some("a") => Some(AutoKind::Always),
            Some("d") => Some(AutoKind::ByDefault),
            _ => None,
        };
        let generated = row["generated"].as_str().filter(|g| !g.is_empty());
        // Which of the sequences counts for it, if one does.
        let named = default.as_deref().and_then(sequence_in);
        let owned = counters.iter().position(|(q, internal)| {
            let own = q
                .owned_by
                .as_ref()
                .is_some_and(|(t, x)| *t == on && *x == c.name);
            let usual = q.ty == c.ty || major < 10 || q.ty == Type::BigInt;
            own && match identity {
                Some(_) => *internal,
                None => {
                    named.as_ref() == Some(&q.name) && !c.nullable && c.ty.is_integer() && usual
                }
            }
        });
        if let Some(kind) = identity.or(owned.map(|_| AutoKind::Serial)) {
            let q = owned.map(|i| counters.remove(i).0);
            c.auto = Some(Auto {
                kind,
                sequence: q.as_ref().map_or_else(
                    || Name::new(&on.schema, format!("{}_{}_seq", on.name, c.name)),
                    |q| q.name.clone(),
                ),
                options: q.map(|q| q.options).unwrap_or_default(),
            });
        } else if let Some(kind) = generated {
            c.computed = default.map(|sql| Computed {
                expression: text::expression(&sql),
                stored: kind == "s",
            });
        } else if let Some(sql) = default {
            c.default = text::default(&sql, &c.ty);
        }
        if let Some(t) = s.tables.iter_mut().find(|t| t.name == on) {
            t.columns.push(c);
        }
    }
    s.sequences = counters.into_iter().map(|(sequence, _)| sequence).collect();

    for row in of("constraint") {
        constraint(s, row, &table_name(row));
    }
    for row in of("view") {
        let definition = statement(&string(row, "definition"));
        s.views.push(View {
            name: name(row),
            materialized: yes(row, "materialized"),
            definition: match major < 16 {
                true => text::unprefixed(&definition),
                false => definition,
            },
            options: strings(row, "options"),
            indexes: Vec::new(),
            comment: some(row, "comment"),
        });
    }
    for row in of("index") {
        let on = table_name(row);
        if !yes(row, "valid") {
            let name = string(row, "name");
            found
                .left_out
                .push(format!("the state of the index {name}, which is not valid"));
        }
        if let Some(t) = s.tables.iter_mut().find(|t| t.name == on) {
            t.indexes.push(index(row));
        } else if let Some(v) = s.views.iter_mut().find(|v| v.name == on) {
            v.indexes.push(index(row));
        }
    }
    for row in of("function") {
        s.functions.push(Function {
            name: name(row),
            arguments: string(row, "arguments"),
            procedure: yes(row, "procedure"),
            definition: statement(&string(row, "definition")),
            comment: some(row, "comment"),
        });
    }
    for row in of("trigger") {
        let definition = statement(&string(row, "definition"));
        s.triggers.push(Trigger {
            name: string(row, "name"),
            on: table_name(row),
            // The word of version 11 and later.
            definition: definition.replace(" EXECUTE PROCEDURE ", " EXECUTE FUNCTION "),
            fires: match row["fires"].as_str() {
                Some("D") => Fires::Never,
                Some("R") => Fires::OnReplicas,
                Some("A") => Fires::Always,
                _ => Fires::Usually,
            },
            comment: some(row, "comment"),
        });
    }
    for row in of("other") {
        let schema = string(row, "schema");
        let name = match schema.is_empty() {
            true => string(row, "name"),
            false => Name::new(schema, string(row, "name")).to_string(),
        };
        let kind = string(row, "kind");
        let definition = match kind.as_str() {
            "collation" => {
                let own = Name::new(string(row, "schema"), string(row, "plain"));
                collation_sql(&own, &row["collation"])
            }
            _ => statement(&string(row, "definition")),
        };
        s.other.push(Other {
            kind,
            name,
            definition,
        });
    }
    for row in of("left") {
        let (kind, name) = (string(row, "kind"), string(row, "name"));
        found.left_out.push(format!("{kind} {name}"));
    }
    found.left_out.sort();
    found.schema.sort();
    Ok(found)
}

fn constraint(s: &mut Schema, row: &Json, on: &Name) {
    let name = string(row, "name");
    let comment = some(row, "comment");
    let kind = string(row, "type");
    let check = |name: String, comment: Option<String>| Check {
        name,
        expression: text::expression(&string(row, "expression")),
        no_inherit: yes(row, "no_inherit"),
        not_valid: yes(row, "not_valid"),
        comment,
    };
    if yes(row, "on_domain") {
        if let Some(d) = s.domains.iter_mut().find(|d| d.name == *on) {
            d.checks.push(check(name, comment));
        }
        return;
    }
    let Some(t) = s.tables.iter_mut().find(|t| t.name == *on) else {
        return;
    };
    let special = yes(row, "special") || yes(row, "has_options") || kind == "x";
    match kind.as_str() {
        _ if special => t.constraints.push(Constraint {
            name,
            definition: text::expression(&string(row, "definition")),
            comment,
        }),
        "p" | "u" => {
            let key = Key {
                name,
                columns: strings(row, "columns"),
                include: strings(row, "include"),
                nulls_equal: yes(row, "nulls_equal"),
                timing: timing(row),
                comment,
            };
            match kind == "p" {
                true => t.primary_key = Some(key),
                false => t.uniques.push(key),
            }
        }
        "f" => t.foreign_keys.push(ForeignKey {
            name,
            columns: strings(row, "columns"),
            table: Name::new(string(row, "target_schema"), string(row, "target")),
            target: strings(row, "target_columns"),
            on_delete: action(row, "on_delete"),
            on_update: action(row, "on_update"),
            on_delete_columns: strings(row, "on_delete_columns"),
            match_full: yes(row, "match_full"),
            timing: timing(row),
            not_valid: yes(row, "not_valid"),
            comment,
        }),
        _ => t.checks.push(check(name, comment)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_types() {
        let ty = |schema: &str, name: &str, text: &str, list: bool| {
            let modified = text.contains('(');
            type_from(&serde_json::json!({
                "schema": schema, "name": name, "text": text, "list": list, "modified": modified,
            }))
        };
        assert_eq!(ty("pg_catalog", "int8", "bigint", false), Type::BigInt);
        assert_eq!(
            ty("pg_catalog", "numeric", "numeric(12,2)", true),
            Type::List(Box::new(Type::Decimal(Some((12, 2)))))
        );
        let time = ty(
            "pg_catalog",
            "timestamptz",
            "timestamp(3) with time zone",
            false,
        );
        let expected = Type::Timestamp {
            precision: Some(3),
            zone: true,
        };
        assert_eq!(time, expected);
        let Type::Native { args, .. } =
            ty("pg_catalog", "interval", "interval day to second(3)", false)
        else {
            panic!("no type of PostgreSQL");
        };
        assert_eq!(args.as_deref(), Some("day to second(3)"));
        let Type::Named { name, args } = ty("ext", "vec(1", "ext.\"vec(1\"(3)", false) else {
            panic!("no type of an extension");
        };
        assert_eq!((name.name.as_str(), args.as_deref()), ("vec(1", Some("3")));
    }

    #[test]
    fn reads_sequences() {
        let row = |json: &str| serde_json::from_str::<Json>(json).unwrap();
        let usual = r#"{"start":1,"step":1,"min":1,"max":2147483647,"cache":1,"cycle":false}"#;
        assert_eq!(
            sequence_options(&row(usual), &Type::Int),
            SequenceOptions::default()
        );
        let old =
            r#"{"start":1,"step":1,"min":1,"max":9223372036854775807,"cache":1,"cycle":false}"#;
        assert_eq!(
            sequence_options(&row(old), &Type::Int),
            SequenceOptions::default()
        );
        let down = r#"{"start":-1,"step":-2,"min":-32768,"max":-1,"cache":5,"cycle":true}"#;
        let expected = SequenceOptions {
            step: Some(-2),
            cache: Some(5),
            cycle: true,
            ..SequenceOptions::default()
        };
        assert_eq!(sequence_options(&row(down), &Type::SmallInt), expected);
        assert_eq!(
            sequence_in("nextval('app.\"My seq\"'::regclass)"),
            Some(Name::new("app", "My seq"))
        );
        assert_eq!(sequence_in("nextval('a'::text)"), None);
    }
}
