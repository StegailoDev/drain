-- PostgreSQL 14 and later.
CREATE TABLE since_14 (a int4multirange, b nummultirange, c tstzmultirange, d pg_snapshot, e xid8, la int4multirange[], f xid8[], n numeric);
INSERT INTO since_14 VALUES ('{}', '{}', '{}', '10:20:10,14,15', '0', '{"{[1,2),[5,9)}",NULL}', '{1,NULL}', 'Infinity'),
  ('{[1,3),[5,8),[10,)}', '{[1.10,2.0],(5,6)}', '{(,)}', '1:1:', '18446744073709551615', '{}', '{}', '-Infinity'), (NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);
CREATE TYPE app.version AS RANGE (SUBTYPE = app.smaller, MULTIRANGE_TYPE_NAME = app.versions);
CREATE TABLE versions (a app.versions, b app.version);
INSERT INTO versions VALUES ('{[1,3),[5,8)}', '[1,3)'), ('{}', 'empty');
CREATE FUNCTION app.sold() RETURNS bigint LANGUAGE sql BEGIN ATOMIC SELECT count(*) FROM by_region; END;
CREATE VIEW sold AS SELECT app.sold() AS n;
