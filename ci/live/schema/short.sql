-- Everything that the schema format has a short form for, and things that only look so.
CREATE SCHEMA "shop.trade";
COMMENT ON SCHEMA "shop.trade" IS 'It has a short name in the file';
CREATE TYPE "shop.trade".kind AS ENUM ('in', 'out');
CREATE FUNCTION "shop.trade".stamp() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END; $$;
COMMENT ON FUNCTION "shop.trade".stamp() IS E'Does; nothing\nyet';
CREATE FUNCTION log_it() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NULL; END; $$;

CREATE TABLE "shop.trade".orders (
  id bigserial PRIMARY KEY,
  state text NOT NULL DEFAULT 'new' CHECK (state IN ('new', 'paid', 'so: "what"')),
  level text CHECK (level IN ('low', 'high')),
  grade varchar(9) CHECK (grade IN ('a', 'b')),
  one text CHECK (one IN ('only')),
  size text CHECK (size = 'x' OR size = 'y'),
  small smallint NOT NULL CHECK (small > 0),
  count integer CHECK (count >= -5),
  total bigint CHECK (total BETWEEN 0 AND 5000000000),
  huge bigint CHECK (huge < 9000000000),
  share numeric(5,2) CHECK (share > 0 AND share <= 100.5),
  rate numeric CHECK (rate >= 0 AND rate <= 1),
  ratio double precision CHECK (ratio > 0),
  scale real CHECK (scale >= -0.5 AND scale <= 1.5),
  noted integer CHECK (noted > 0),
  label text CHECK (length(label) <= 80),
  code text NOT NULL CHECK (length(code) BETWEEN 1 AND 8),
  named integer CONSTRAINT "it's positive" CHECK (named > 0),
  valid integer,
  kind "shop.trade".kind DEFAULT 'in',
  trigger integer, before integer, after integer, up integer, step integer,
  CHECK (small < 100 AND count < 100),
  CONSTRAINT long CHECK (state = 'new' AND level IS NULL AND label IS NULL OR state = 'paid' AND level = 'a OR b' AND label IS NOT NULL OR total > 100)
);
COMMENT ON CONSTRAINT orders_noted_check ON "shop.trade".orders IS 'Why not';
ALTER TABLE "shop.trade".orders ADD CONSTRAINT orders_valid_check CHECK (valid > 0) NOT VALID;
CREATE TABLE "shop.trade".lines (of bigint REFERENCES "shop.trade".orders ON DELETE CASCADE, by bigint REFERENCES users);

CREATE TRIGGER stamp BEFORE INSERT ON "shop.trade".orders FOR EACH ROW EXECUTE PROCEDURE "shop.trade".stamp();
CREATE TRIGGER second BEFORE UPDATE OF state, "before" ON "shop.trade".orders FOR EACH ROW WHEN (OLD.state IS DISTINCT FROM NEW.state OR NEW.label = 'x: y') EXECUTE PROCEDURE "shop.trade".stamp('a', 'it''s: "b"');
CREATE TRIGGER log_it AFTER INSERT OR DELETE OR TRUNCATE ON "shop.trade".orders FOR EACH STATEMENT EXECUTE PROCEDURE log_it();
CREATE CONSTRAINT TRIGGER at_last AFTER INSERT OR UPDATE ON "shop.trade".orders DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE PROCEDURE log_it();
CREATE CONSTRAINT TRIGGER perhaps AFTER DELETE ON "shop.trade".orders DEFERRABLE FOR EACH ROW EXECUTE PROCEDURE log_it();
ALTER TABLE "shop.trade".orders ENABLE ALWAYS TRIGGER perhaps;
ALTER TABLE "shop.trade".orders DISABLE TRIGGER log_it;
COMMENT ON TRIGGER second ON "shop.trade".orders IS 'Only if it changes';
CREATE VIEW paid AS SELECT id FROM "shop.trade".orders WHERE state = 'paid';
CREATE TRIGGER instead INSTEAD OF INSERT ON paid FOR EACH ROW EXECUTE PROCEDURE "shop.trade".stamp();
