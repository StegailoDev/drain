-- A database with something of everything that drain reads, for PostgreSQL 9.6 and later.
CREATE EXTENSION citext;
CREATE SCHEMA app;
COMMENT ON SCHEMA app IS 'Things of the app';
CREATE SCHEMA "odd one";
CREATE TYPE plan AS ENUM ('free', 'pro', 'team');
COMMENT ON TYPE plan IS 'What somebody pays for';
CREATE TYPE app.mood AS ENUM ('good', 'so so', 'bad', 'now');
CREATE TYPE app.items_state AS ENUM ('new', 'in use', 'gone');
CREATE TYPE app.point AS (x integer, "Y" numeric(5,2), name text COLLATE "C");
CREATE TYPE app.span AS RANGE (SUBTYPE = timestamptz);
CREATE DOMAIN app.posint AS integer CHECK (VALUE > 0);
CREATE DOMAIN short AS varchar(20) DEFAULT 'x' NOT NULL CONSTRAINT not_empty CHECK (VALUE <> '') CHECK (length(VALUE) > 0);
COMMENT ON DOMAIN short IS 'Short';
CREATE SEQUENCE app.ticket START 100 INCREMENT 5 MAXVALUE 100000 CACHE 20 CYCLE;
CREATE SEQUENCE down INCREMENT -1;

CREATE FUNCTION app.touch() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  -- 'quotes', "names" and $ signs

  NEW.changed := now();   
  RETURN NEW;
END $$;
CREATE FUNCTION app.double(n integer) RETURNS integer LANGUAGE sql IMMUTABLE STRICT AS 'SELECT n * 2';
CREATE FUNCTION app.double(n text, sep text DEFAULT ', ') RETURNS text LANGUAGE sql IMMUTABLE AS $$ SELECT n || sep || n $$;
COMMENT ON FUNCTION app.double(integer) IS 'It''s twice';

CREATE TABLE users (
  id bigserial PRIMARY KEY,
  email citext NOT NULL UNIQUE,
  name varchar(80) NOT NULL DEFAULT 'nobody',
  "displayName" text,
  plan plan NOT NULL DEFAULT 'free',
  balance numeric(12,2) NOT NULL DEFAULT 0,
  score double precision DEFAULT -1.5,
  tags text[] NOT NULL DEFAULT '{}',
  data jsonb NOT NULL DEFAULT '{}',
  raw json,
  active boolean NOT NULL DEFAULT true,
  created timestamptz NOT NULL DEFAULT now(),
  changed timestamp(3) DEFAULT (now() AT TIME ZONE 'utc'),
  born date,
  wakes time,
  pause interval DEFAULT '1 day',
  avatar bytea,
  address inet,
  country char(2) DEFAULT 'de',
  manager bigint REFERENCES users ON DELETE SET NULL,
  role text NOT NULL DEFAULT 'user' CHECK (role IN ('user', 'admin')),
  kind varchar(9) NOT NULL DEFAULT 'a' CHECK (kind IN ('a', 'b')),
  UNIQUE (name, country),
  CONSTRAINT "rich or active" CHECK (balance >= 0 OR active)
);
COMMENT ON TABLE users IS 'People: who can log in
and who could';
COMMENT ON COLUMN users.name IS 'Shown to others';
COMMENT ON CONSTRAINT "rich or active" ON users IS 'Or both';
CREATE INDEX ON users (created DESC);
CREATE INDEX ON users (name, lower(email::text));
CREATE INDEX users_tags ON users USING gin (tags);
CREATE INDEX users_data ON users USING gin (data jsonb_path_ops) WITH (fastupdate = off);
CREATE UNIQUE INDEX one_admin ON users (role) WHERE role = 'admin' AND active;
CREATE INDEX users_odd ON users (name COLLATE "C" varchar_pattern_ops DESC NULLS LAST, born NULLS FIRST);
COMMENT ON INDEX users_tags IS 'For the search';

CREATE TABLE app.items (
  id uuid PRIMARY KEY,
  number smallserial,
  state app.items_state NOT NULL DEFAULT 'in use',
  mood app.mood[] DEFAULT '{good}',
  last_mood app.mood DEFAULT 'now',
  owner bigint NOT NULL,
  amount app.posint DEFAULT 1,
  ticket bigint DEFAULT nextval('app.ticket'),
  size app.point,
  label short,
  name text COLLATE "C" DEFAULT lower('ABC'),
  changed timestamptz,
  bits bit(3) DEFAULT B'101',
  flags varbit(8),
  money money,
  doc tsvector,
  CONSTRAINT items_to_users FOREIGN KEY (owner) REFERENCES users ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED,
  CHECK (app.double(number) > 0) NO INHERIT
) WITH (fillfactor = 70, autovacuum_enabled = false, toast.autovacuum_enabled = false);
CREATE INDEX ON app.items (app.double(number), last_mood);
ALTER TABLE app.items ADD CONSTRAINT late CHECK (amount < 100) NOT VALID;
ALTER TABLE app.items ALTER COLUMN name SET STORAGE EXTERNAL, ALTER COLUMN owner SET STATISTICS 500, ALTER COLUMN owner SET (n_distinct = 5);
CREATE SEQUENCE app.lines_seq OWNED BY app.items.number;

-- Two that need each other, one that has at most one of the other, and names that are
-- words elsewhere.
CREATE TABLE teams (id serial PRIMARY KEY, name text NOT NULL, lead bigint NOT NULL REFERENCES users ON DELETE RESTRICT);
ALTER TABLE users ADD team_id integer REFERENCES teams ON DELETE SET NULL;
CREATE TABLE profiles (
  user_id bigint PRIMARY KEY REFERENCES users ON DELETE CASCADE,
  type text NOT NULL, class text DEFAULT 'a:b', "HTML" text, metadata jsonb, "2fa" boolean DEFAULT false,
  big bigint NOT NULL DEFAULT 9007199254740993,
  about text DEFAULT E'it''s\n"\\`${x}%' CHECK (about NOT LIKE '%``%' AND about <> ':x;y')
);
COMMENT ON COLUMN profiles.about IS E'Two lines; of\n`text` with "quotes": */';
CREATE TABLE categories (
  id integer CONSTRAINT category_key PRIMARY KEY,
  parent_id integer CONSTRAINT to_parent REFERENCES categories,
  code varchar(9) CONSTRAINT one_code UNIQUE,
  CONSTRAINT "odd; name" UNIQUE (parent_id, code)
);

CREATE TABLE "odd one"."My Table" (
  "select" integer NOT NULL,
  "a ""b" integer NOT NULL,
  key integer,
  PRIMARY KEY ("select", "a ""b")
);
CREATE TABLE lines (
  a integer, b integer, c integer,
  "index" integer,
  PRIMARY KEY (b, a),
  FOREIGN KEY (a, b) REFERENCES "odd one"."My Table" MATCH FULL,
  CONSTRAINT lines_c UNIQUE (c) DEFERRABLE
);
CREATE UNLOGGED TABLE cache (k text PRIMARY KEY, v text);
CREATE TABLE empty ();
CREATE TABLE base (id integer NOT NULL, note text);
CREATE TABLE derived (more integer DEFAULT 5, CHECK (more > id)) INHERITS (base);
CREATE EXTENSION btree_gist;
CREATE TABLE booking (room integer, during tstzrange, EXCLUDE USING gist (room WITH =, during WITH &&));

CREATE TRIGGER touch BEFORE INSERT OR UPDATE OF name, state ON app.items FOR EACH ROW WHEN (NEW.name IS NOT NULL) EXECUTE PROCEDURE app.touch();
CREATE TRIGGER off AFTER DELETE ON app.items FOR EACH ROW EXECUTE PROCEDURE app.touch();
ALTER TABLE app.items DISABLE TRIGGER off;
COMMENT ON TRIGGER touch ON app.items IS 'Keeps the time';

-- Made in an order in which one needs the other, and names that sort the other way.
CREATE VIEW z_people AS SELECT id, name, lower(name) AS small FROM users WHERE active;
CREATE VIEW a_people AS SELECT p.id, i.state FROM z_people p JOIN app.items i ON i.owner = p.id;
CREATE VIEW guarded WITH (security_barrier = true) AS SELECT u.id FROM users u WHERE u.plan = 'pro';
COMMENT ON VIEW z_people IS 'Only active ones';
CREATE MATERIALIZED VIEW app.totals AS SELECT owner, count(*) AS n FROM app.items GROUP BY owner;
CREATE UNIQUE INDEX ON app.totals (owner);
CREATE FUNCTION app.of_user(u users) RETURNS SETOF app.items LANGUAGE sql STABLE AS 'SELECT * FROM app.items WHERE owner = u.id';

CREATE AGGREGATE app.product(integer) (SFUNC = int4mul, STYPE = integer, INITCOND = '1');
ALTER TABLE users ENABLE ROW LEVEL SECURITY;
CREATE POLICY own ON users FOR SELECT USING (name = current_user);
CREATE RULE nothing AS ON DELETE TO cache DO INSTEAD NOTHING;
CREATE FUNCTION app.same(a app.point, b app.point) RETURNS boolean LANGUAGE sql IMMUTABLE AS 'SELECT a.x = b.x';
CREATE OPERATOR app.=~ (PROCEDURE = app.same, LEFTARG = app.point, RIGHTARG = app.point, COMMUTATOR = OPERATOR(app.=~));
CREATE FUNCTION app.to_text(app.point) RETURNS text LANGUAGE sql IMMUTABLE AS 'SELECT $1.name';
CREATE CAST (app.point AS text) WITH FUNCTION app.to_text(app.point) AS ASSIGNMENT;
