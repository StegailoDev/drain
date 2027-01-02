-- PostgreSQL 12 and later.
CREATE TABLE computed (
  id integer PRIMARY KEY,
  first text, last text,
  full_name text GENERATED ALWAYS AS (CASE WHEN first IS NULL THEN last ELSE first || ' ' || last END) STORED,
  UNIQUE (first) INCLUDE (last)
);
CREATE INDEX ON computed (first) INCLUDE (full_name);
CREATE TABLE logs (at date NOT NULL, id bigint NOT NULL, text text, PRIMARY KEY (at, id)) PARTITION BY RANGE (at);
CREATE TABLE logs_old PARTITION OF logs DEFAULT;
CREATE TABLE logs_2026 PARTITION OF logs FOR VALUES FROM ('2026-01-01') TO ('2027-01-01') PARTITION BY LIST (id);
CREATE TABLE logs_2026_1 PARTITION OF logs_2026 FOR VALUES IN (1, 2);
CREATE INDEX ON logs (text);
CREATE INDEX ON logs_old (id);
CREATE PROCEDURE app.clean(days integer) LANGUAGE sql AS 'DELETE FROM logs WHERE at < current_date - days';
CREATE TRIGGER logs_touch AFTER INSERT ON logs FOR EACH ROW EXECUTE FUNCTION app.touch();
