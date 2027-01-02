-- PostgreSQL 15 and later.
CREATE TABLE modern (
  a integer, b integer, c integer,
  UNIQUE NULLS NOT DISTINCT (a, b),
  FOREIGN KEY (a, b) REFERENCES "odd one"."My Table" ON DELETE SET NULL (b)
);
CREATE UNIQUE INDEX modern_c ON modern (c) NULLS NOT DISTINCT;
ALTER TABLE modern ADD d text COMPRESSION lz4;
CREATE VIEW invoker WITH (security_invoker = true) AS SELECT count(*) AS n FROM modern;
CREATE FUNCTION app.atomic(n integer) RETURNS bigint LANGUAGE sql BEGIN ATOMIC SELECT count(*) + n FROM modern; END;
