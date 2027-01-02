-- Prints for every table, sequence, view and large object what is in it, so that two
-- databases can be compared: once in PostgreSQL's binary form, bit by bit, and once as
-- text, where the numbers of types do not matter.
\set ON_ERROR_STOP 1
\pset format unaligned
\pset tuples_only on
\pset pager off
SET extra_float_digits = 3;
SET timezone = 'UTC';
SET datestyle = 'ISO, YMD';
SET search_path = '';
SET client_min_messages = error;
CREATE TEMP TABLE columns AS
  WITH RECURSIVE types AS (
    SELECT t.oid, t.oid AS inner_oid, 0 AS deep FROM pg_catalog.pg_type t
    UNION ALL
    SELECT o.oid, n.oid, deep + 1 FROM types o JOIN pg_catalog.pg_type t ON t.oid = o.inner_oid
    CROSS JOIN LATERAL (SELECT t.typelem WHERE t.typelem <> 0 UNION ALL SELECT t.typbasetype WHERE t.typtype = 'd'
      UNION ALL SELECT r.rngsubtype FROM pg_catalog.pg_range r WHERE r.rngtypid = t.oid) n(oid)
    WHERE deep < 5
  ), bad AS (
    -- Their binary form has numbers of types or other things, or there is none.
    SELECT o.oid FROM types o JOIN pg_catalog.pg_type t ON t.oid = o.inner_oid
    WHERE t.typtype = 'c' OR t.typname LIKE 'reg%' OR t.typsend = 0 OR t.typelem >= 16384
  )
  SELECT c.oid, pg_catalog.format('%I.%I', n.nspname, c.relname) AS name, c.relkind, c.relispopulated AS filled,
    pg_catalog.string_agg(pg_catalog.quote_ident(a.attname), ', ' ORDER BY a.attname) FILTER (WHERE a.atttypid NOT IN (SELECT b.oid FROM bad b)) AS safe,
    pg_catalog.string_agg(pg_catalog.quote_ident(a.attname), ', ' ORDER BY a.attname) AS all_of_them,
    CASE WHEN c.relkind = 'p' THEN ' ORDER BY n' END AS ordered
  FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
  LEFT JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
  -- Hashes of enums depend on their numbers, so only all parts together are the same.
  WHERE (c.relkind IN ('r', 'm') AND c.relname NOT LIKE 'hashed\__' OR c.relname = 'hashed') AND n.nspname NOT LIKE 'pg\_%' AND n.nspname <> 'information_schema'
  GROUP BY c.oid, n.nspname, c.relname, c.relkind, c.relispopulated;
\set quiet on
\t on
SELECT pg_catalog.format('\echo %s', name) || E'\n' || CASE WHEN relkind = 'm' AND NOT filled THEN '\echo not filled' ELSE
    pg_catalog.concat(pg_catalog.format(E'\\copy (SELECT %s FROM %s%s%s) TO PROGRAM ''md5sum'' (FORMAT binary)\n', safe, CASE WHEN relkind <> 'p' THEN 'ONLY ' END, name, ordered),
    pg_catalog.format(E'\\copy (SELECT %s FROM %s%s%s) TO PROGRAM ''md5sum''', all_of_them, CASE WHEN relkind <> 'p' THEN 'ONLY ' END, name, ordered)) END
  FROM columns ORDER BY name COLLATE "C" \g /tmp/rows-to-ask.sql
\i /tmp/rows-to-ask.sql
SELECT pg_catalog.format('SELECT %L, last_value, is_called FROM %I.%I;', n.nspname || '.' || c.relname, n.nspname, c.relname) FROM pg_catalog.pg_class c
  JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace WHERE c.relkind = 'S' ORDER BY n.nspname::pg_catalog.text COLLATE "C", c.relname::pg_catalog.text COLLATE "C" \g /tmp/rows-to-ask.sql
\i /tmp/rows-to-ask.sql
SELECT 'large object', oid, pg_catalog.md5(pg_catalog.lo_get(oid)) FROM pg_catalog.pg_largeobject_metadata ORDER BY oid;
