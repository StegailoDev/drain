-- Values of all kinds, and the ends of what they can be. For PostgreSQL 9.6 and later.
CREATE SCHEMA app;
CREATE SCHEMA "odd ""one'";
CREATE EXTENSION citext;
CREATE EXTENSION hstore SCHEMA app;
CREATE EXTENSION ltree;

-- One column of every type that there is, with nothing in it.
DO $$
DECLARE t record; n integer := 0;
BEGIN
  CREATE TABLE every_type (row integer);
  FOR t IN SELECT format_type(oid, NULL) AS name, oid FROM pg_type
    WHERE typnamespace = 'pg_catalog'::regnamespace AND typtype IN ('b', 'r', 'm') AND typrelid = 0
    AND (typelem = 0 OR NOT EXISTS (SELECT 1 FROM pg_type e WHERE e.oid = pg_type.typelem AND e.typtype IN ('c', 'p')))
    ORDER BY typname
  LOOP
    n := n + 1;
    EXECUTE format('ALTER TABLE every_type ADD c%s %s', n, CASE t.name WHEN 'char' THEN '"char"' ELSE t.name END);
  END LOOP;
  INSERT INTO every_type (row) VALUES (1), (NULL), (3);
END $$;

CREATE TABLE bools (id serial PRIMARY KEY, v boolean, list boolean[]);
INSERT INTO bools (v, list) VALUES (true, '{t,f,NULL}'), (false, '{}'), (NULL, NULL), (true, '{{t,f},{f,NULL}}');

CREATE TABLE integers (a smallint, b integer, c bigint, d oid, e xid, f cid, g money, same integer, seven bigint, la smallint[], lb integer[], lc bigint[]);
INSERT INTO integers VALUES
  (-32768, -2147483648, -9223372036854775808, 0, '0', '0', '-92233720368547758.08', 5, -7, '{-32768,32767}', '{}', '{NULL}'),
  (32767, 2147483647, 9223372036854775807, 4294967295, '4294967295', '4294967295', '92233720368547758.07', 5, 700000000000, '{{1,2},{3,4}}', '[-2:0]={1,NULL,3}', '[0:0][5:6]={{1,2}}'),
  (0, 0, 0, 1, '1', '1', '0', 5, 7000000000000000000, NULL, '{{{1},{2}},{{3},{4}}}', '{0}'),
  (NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);

CREATE TABLE floats (a real, b double precision, la real[], lb double precision[]);
INSERT INTO floats VALUES ('NaN', 'NaN', '{NaN,-0,Infinity}', '{NaN,-0,-Infinity}'), ('Infinity', '-Infinity', NULL, '{}'), ('-0', '-0', '{}', NULL),
  (1.17549435e-38, 2.2250738585072014e-308, '{1e-45}', '{4.9406564584124654e-324}'), (3.4028235e38, 1.7976931348623157e308, NULL, NULL),
  (0.1, 0.1, NULL, '{0.1,0.2,0.30000000000000004}'), (NULL, NULL, NULL, NULL), (-1e-45, -4.9406564584124654e-324, NULL, NULL), (19.99, 19.99, NULL, NULL);
CREATE TABLE prices AS SELECT (i * 7 % 1000) / 100.0::double precision AS price, ((i % 50) * 0.5)::real AS half, sqrt(i) AS root FROM generate_series(1, 3000) i;

CREATE TABLE numerics (a numeric, b numeric(20, 5), c numeric(3, 0), list numeric[]);
INSERT INTO numerics VALUES ('NaN', 'NaN', 'NaN', '{NaN,1.50,NULL,0.000}'), (0, 0, 0, '{}'), ('0.000', '0.00001', 1, NULL), ('-0.10', -1.5, -999, NULL), ('1e1000', 999999999999999.99999, 999, NULL),
  ('1.0', NULL, NULL, NULL), ('1.00000', NULL, NULL, NULL), ('100000000', NULL, NULL, NULL), ('10000.0001', NULL, NULL, NULL), ('1e-1000', NULL, NULL, NULL), (NULL, NULL, NULL, NULL),
  ('123456789012345678901234567890.123456789012345678901234567890', NULL, NULL, NULL), ('9223372036854775807', NULL, NULL, NULL), ('9223372036854775808', NULL, NULL, NULL),
  ('-9223372036854775808', NULL, NULL, NULL), ('0.9223372036854775807', NULL, NULL, NULL), ('1e131071', NULL, NULL, NULL), ('1e-16383', NULL, NULL, NULL);
CREATE TABLE amounts AS SELECT (i * 37 % 100000 / 100.0)::numeric(12, 2) AS total, i::numeric AS whole, (i / 8.0)::numeric AS eighth FROM generate_series(-1500, 1500) i;

CREATE TABLE times (a date, b time, c timetz, d timestamp, e timestamptz, f interval, la date[], le timestamptz[], lf interval[]);
INSERT INTO times VALUES
  ('4713-01-01 BC', '00:00', '00:00+15:59:59', '4713-01-01 00:00 BC', '4713-01-02 00:00+00 BC', '-178000000 years', '{infinity,-infinity,NULL}', '{infinity}', '{}'),
  ('5874897-12-31', '24:00', '24:00-15:59:59', '294276-12-31 23:59:59.999999', '294276-12-30 23:59:59.999999+00', '178000000 years', '{0044-03-15 BC}', '{-infinity,2000-01-01 00:00+00}', '{1 mon -1 day 00:00:00.000001,NULL}'),
  ('infinity', '23:59:59.999999', '12:00:00.000001+05:30', 'infinity', 'infinity', '1 mon -30 days 720:00:00', NULL, NULL, NULL),
  ('-infinity', '00:00:00.000001', '00:00+00', '-infinity', '-infinity', '0', NULL, NULL, NULL),
  ('2000-01-01', '12:34:56', '12:34:56-08', '2000-01-01', '1999-12-31 23:59:59.999999+00', '-00:00:00.000001', NULL, NULL, NULL),
  ('0001-01-01', NULL, NULL, '0001-12-31 23:00 BC', '2026-03-29 02:30:00+01', '30 days', NULL, NULL, NULL),
  (NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);
CREATE TABLE ticks AS SELECT '2026-01-01 00:00+00'::timestamptz + i * interval '1 minute' AS at, ('2026-01-01'::date + i / 100) AS day, i * interval '1 second' AS past FROM generate_series(1, 3000) i;

CREATE TABLE texts (id serial PRIMARY KEY, a text, b varchar(10), c char(5), d "char", e name, f citext, g bytea, la text[], lg bytea[], lf citext[]);
INSERT INTO texts (a, b, c, d, e, f, g, la, lg, lf) VALUES
  ('', '', '', '', '', '', '', '{}', '{}', '{}'),
  (NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL),
  (E'\\N', E'\\.', '  x', '\', 'a b', 'ÄöÜ', '\x00', '{"",NULL,"NULL","a,b","{}","\"","\\"}', '{"\\x00ff",NULL,"\\x"}', '{Aa,NULL}'),
  (E'tab\tline\nreturn\r\nback\\slash "double" ''single'' \x01\x7f', E'\b\f\v', 'x', E'\x7f', repeat('n', 63), E'\n', decode('00ff0d0a1a5c2e', 'hex'), '{{a,b},{c,NULL}}', NULL, NULL),
  ('日本語 🐘 é é', 'ж', 'жжж', 'a', 'ключ', 'Straße', convert_to('🐘', 'UTF8'), '[3:4]={x,y}', NULL, NULL),
  (repeat('0123456789', 200000), NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL),
  ((SELECT string_agg(md5(i::text), '') FROM generate_series(1, 20000) i), NULL, NULL, NULL, NULL, NULL, (SELECT string_agg(decode(md5(i::text), 'hex'), '') FROM generate_series(1, 70000) i), NULL, NULL, NULL);

CREATE TABLE others (a uuid, b json, c jsonb, d xml, e bit(5), f varbit, g inet, h cidr, i macaddr, j tsvector, k tsquery, l tid, m pg_lsn, n txid_snapshot, o refcursor, p int2vector, q oidvector, lb json[], lc jsonb[], ld xml[], lf varbit[], lg inet[], lj tsvector[]);
INSERT INTO others VALUES
  ('00000000-0000-0000-0000-000000000000', ' { "a" : 1, "a": 2 , "é":"\u00e9"} ', ' { "a" : 1.50, "a": 2.00, "b": [null, true, "x"] } ', '<a>x</a>', B'10101', B'', '0.0.0.0/0', '10.0.0.0/8', '00:00:00:00:00:00', '', '', '(0,0)', '0/0', '10:20:10,14,15', 'c', '1 2 -3', '', '{"{}","[1, 2]",NULL}', '{"{}","[1, 2]",NULL}', '{<a/>,NULL}', '{101,"",NULL}', '{::1,10.1.2.3/8}', '{"a b",NULL}'),
  ('ffffffff-ffff-ffff-ffff-ffffffffffff', '1e5', '"\u0001 \\ \" /"', 'no root <b/> &amp; no', B'00000', B'1', '::ffff:1.2.3.4', '2001:db8::/32', 'ff:ff:ff:ff:ff:ff', $$'a':1A,2B,3 'b c':4,5D 'it''s' 'é':16383$$, $$'a':*A & !( 'b' | 'it''s':BC ) <-> 'c'$$, '(4294967295,65535)', 'FFFFFFFF/FFFFFFFF', '1:1:', '', '', '1 2 4294967295', NULL, NULL, NULL, NULL, NULL, NULL),
  (NULL, NULL, NULL, '<?xml version="1.0" encoding="UTF-8"?><x>é</x>', NULL, (SELECT string_agg('1', '')::varbit FROM generate_series(1, 1001)), '10.1.2.3/8', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL),
  ('a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', 'null', 'null', NULL, NULL, B'0000000100000010', '2001:db8::1/64', '::/0', NULL, NULL, '!!a', NULL, NULL, NULL, NULL, NULL, NULL, '{}', '{}', NULL, NULL, '{}', '{}');

CREATE TABLE shapes (a point, b line, c lseg, d box, e path, f polygon, g circle, la point[], ld box[]);
INSERT INTO shapes VALUES ('(0,-0)', '{1,-1,0}', '[(0,0),(1,1)]', '(1,1),(0,0)', '((0,0),(1,1),(2,0))', '((0,0),(1,1),(2,0))', '<(0,0),1>', '{"(1,2)","(3,4)",NULL}', '{(1,1),(0,0);(2,2),(1,1)}'),
  ('(Infinity,NaN)', '{0,1,1e300}', '[(-1e300,0),(0.1,0.2)]', '(0,0),(0,0)', '[(0,0)]', '((0,0))', '<(1,2),0>', '{}', '{}'), (NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);

CREATE TABLE ranges (a int4range, b int8range, c numrange, d tsrange, e tstzrange, f daterange, la int4range[], lc numrange[]);
INSERT INTO ranges VALUES ('empty', 'empty', 'empty', 'empty', 'empty', 'empty', '{empty,"[1,2)",NULL}', '{"[1.10,2.0]"}'), ('(,)', '(,5)', '[1.50,)', '(,)', '[2026-01-01 00:00+00,infinity]', '[-infinity,infinity)', '{}', '{}'),
  ('[1,10)', '[-9223372036854775808,9223372036854775807)', '(1.0,2.000]', '("2026-01-01","2026-02-01"]', '["2026-01-01 00:00+00","2026-02-01 00:00+00")', '[2026-01-01,2026-02-01)', NULL, NULL), (NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);

-- Types that somebody has made.
CREATE TYPE app.mood AS ENUM ('good', '', 'so "so"', 'жаль');
CREATE DOMAIN app.small AS integer CHECK (VALUE < 1000);
CREATE DOMAIN app.smaller AS app.small CHECK (VALUE < 100);
CREATE DOMAIN app.list AS integer[] CHECK (array_length(VALUE, 1) < 5);
CREATE TYPE app.point AS (x integer, "Y y" numeric(5,2), mood app.mood);
CREATE TYPE app.deep AS (at app.point, many app.point[], name text, n app.smaller);
CREATE TYPE app.span AS RANGE (SUBTYPE = text, COLLATION = "C");
CREATE TYPE "odd ""one'"."Type, ""x""" AS ENUM ('a');
CREATE TYPE app.odd_range AS RANGE (SUBTYPE = app.point);
CREATE TABLE made (id integer, mood app.mood, small app.smaller, list app.list, point app.point, deep app.deep, span app.span, odd "odd ""one'"."Type, ""x""", odd_range app.odd_range,
  moods app.mood[], points app.point[], deeps app.deep[], spans app.span[], whole bools, label ltree, store app.hstore, stores app.hstore[]);
INSERT INTO made VALUES
  (1, 'good', 5, '{1,2}', '(1,2.50,good)', '("(1,2.50,good)","{""(,,)"",NULL}","a,b",7)', '[a,b)', 'a', '["(1,1,good)","(2,1,good)")', '{good,"",NULL,"so \"so\""}', '{"(1,2.5,жаль)",NULL,"(,,)"}', '{"(,,,)"}', '{empty,"[a,\"b,c\"]"}', '(1,t,"{t,f}")', 'a.b.c', 'a=>1, "b c"=>NULL', '{"a=>1"}'),
  (2, '', -2147483648, '{}', '(,,)', '(,{},"",)', 'empty', NULL, 'empty', '{}', '{}', '{}', '{}', '(,,)', '', '', '{}'),
  (3, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL),
  (4, 'so "so"', 99, '[2:3]={NULL,5}', '(1,,"")', NULL, '(,"")', 'a', '(,)', '{{good,good},{"",жаль}}', NULL, NULL, NULL, NULL, NULL, NULL, NULL);

-- Names.
CREATE TABLE "odd ""one'"."Table, ""x""" ("select" integer PRIMARY KEY, "a ""b'\" text, "столбец" text, "$1" integer);
INSERT INTO "odd ""one'"."Table, ""x""" VALUES (1, 'x', 'y', 2), (2, NULL, '', NULL);
CREATE VIEW "odd ""one'"."v %s" AS SELECT "столбец" AS "a;b" FROM "odd ""one'"."Table, ""x""";

-- Types that are only known as text.
CREATE TABLE as_text (id serial PRIMARY KEY, a regclass, b regproc, c regtype, d regprocedure, e regoper, f regoperator, g aclitem, h regtype[], i aclitem[], n integer);
INSERT INTO as_text (a, b, c, d, e, f, g, h, i, n) VALUES ('bools', 'pg_catalog.now', 'app.mood', 'pg_catalog.lower(text)', 'pg_catalog.||/', 'pg_catalog.+(integer,integer)', 'postgres=r/postgres', '{integer,app.mood,NULL}', '{postgres=arwdDxt/postgres}', 1),
  ('"odd ""one''"."Table, ""x"""'::text::regclass, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 2), (0, 0, 0, 0, 0, 0, NULL, '{}', '{}', NULL);

-- Tables of all shapes.
CREATE TABLE nothing_in_it (id bigserial PRIMARY KEY, name text);
CREATE TABLE no_columns ();
INSERT INTO no_columns DEFAULT VALUES;
INSERT INTO no_columns DEFAULT VALUES;
INSERT INTO no_columns DEFAULT VALUES;
CREATE TABLE no_key (a integer, b text);
INSERT INTO no_key VALUES (1, 'x'), (1, 'x'), (NULL, NULL);
CREATE TABLE has_gone (a integer, gone text, b integer);
INSERT INTO has_gone VALUES (1, 'x', 2);
ALTER TABLE has_gone DROP gone, ADD late text DEFAULT 'later';
INSERT INTO has_gone VALUES (3, 4, 'now');
CREATE UNLOGGED TABLE unlogged_one AS SELECT 1 AS a;
CREATE TABLE parents (id serial PRIMARY KEY, name text DEFAULT 'p');
CREATE TABLE children (age integer, CHECK (age > 0)) INHERITS (parents);
CREATE TABLE grandchildren (toys text[]) INHERITS (children);
INSERT INTO parents (name) VALUES ('a'), ('b');
INSERT INTO children (name, age) VALUES ('c', 3);
INSERT INTO grandchildren (name, age, toys) VALUES ('d', 1, '{ball}');

-- Two that need each other, and one that needs itself: the first row the last one.
CREATE TABLE hens (id integer PRIMARY KEY, egg integer NOT NULL);
CREATE TABLE eggs (id integer PRIMARY KEY, hen integer NOT NULL REFERENCES hens);
ALTER TABLE hens ADD CONSTRAINT hens_egg FOREIGN KEY (egg) REFERENCES eggs DEFERRABLE INITIALLY DEFERRED;
COMMENT ON CONSTRAINT hens_egg ON hens IS 'Which was first';
BEGIN;
INSERT INTO hens SELECT i, 501 - i FROM generate_series(1, 500) i;
INSERT INTO eggs SELECT i, 501 - i FROM generate_series(1, 500) i;
COMMIT;
CREATE TABLE chain (id integer PRIMARY KEY, next integer);
INSERT INTO chain SELECT i, nullif(i + 1, 1001) FROM generate_series(1, 1000) i;
ALTER TABLE chain ADD FOREIGN KEY (next) REFERENCES chain;

-- Triggers and rules that would show if loading set them off.
CREATE TABLE watched (id serial PRIMARY KEY, note text, seen integer NOT NULL DEFAULT 0);
CREATE TABLE seen_rows (id integer);
CREATE FUNCTION app.watch() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN INSERT INTO public.seen_rows VALUES (NEW.id); NEW.seen := NEW.seen + 1; RETURN NEW; END $$;
CREATE TRIGGER watch BEFORE INSERT ON watched FOR EACH ROW EXECUTE PROCEDURE app.watch();
CREATE TRIGGER always BEFORE INSERT ON watched FOR EACH ROW EXECUTE PROCEDURE app.watch();
ALTER TABLE watched ENABLE ALWAYS TRIGGER always;
CREATE TRIGGER asleep BEFORE INSERT ON watched FOR EACH ROW EXECUTE PROCEDURE app.watch();
ALTER TABLE watched DISABLE TRIGGER asleep;
INSERT INTO watched (note) VALUES ('a'), ('b');
CREATE TABLE ruled (id integer);
INSERT INTO ruled VALUES (1), (2);
CREATE RULE nothing AS ON INSERT TO ruled DO INSTEAD NOTHING;

-- What is made of the rows.
CREATE TABLE sales (id serial PRIMARY KEY, region text, amount numeric(10,2));
INSERT INTO sales (region, amount) SELECT 'r' || i % 7, i / 3.0 FROM generate_series(1, 2000) i;
CREATE INDEX ON sales (region, amount DESC);
CREATE MATERIALIZED VIEW by_region AS SELECT region, sum(amount) AS total FROM sales GROUP BY region;
CREATE UNIQUE INDEX ON by_region (region);
CREATE MATERIALIZED VIEW a_total AS SELECT sum(total) AS total FROM by_region;
CREATE MATERIALIZED VIEW not_filled AS SELECT * FROM sales WITH NO DATA;
-- Only possible with the primary key.
CREATE VIEW by_key AS SELECT s.*, count(*) AS n FROM sales s GROUP BY s.id;

CREATE SEQUENCE app.ticket START 100 INCREMENT 5;
SELECT nextval('app.ticket'), nextval('app.ticket');
CREATE SEQUENCE app.fresh START 42;
CREATE SEQUENCE down INCREMENT -1;
SELECT setval('down', -9223372036854775807, false);
SELECT setval('nothing_in_it_id_seq', 77);

SELECT lo_from_bytea(5000, ''), lo_from_bytea(5001, 'small'), lo_from_bytea(4294967290, (SELECT string_agg(decode(md5(i::text), 'hex'), '') FROM generate_series(1, 40000) i));
