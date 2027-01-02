-- Where the database begins.
CREATE TYPE plan AS ENUM ('free', 'pro', 'old');
CREATE TABLE users (
  id bigserial PRIMARY KEY,
  name varchar(40) NOT NULL,
  plan plan NOT NULL DEFAULT 'free'
);
CREATE TABLE books (
  id bigserial PRIMARY KEY,
  name text NOT NULL,
  price text NOT NULL,
  state text,
  junk text,
  code varchar(20) NOT NULL
);
CREATE INDEX books_name_idx ON books (name);
CREATE TABLE visits (at timestamptz NOT NULL DEFAULT now(), book bigint, note text);
CREATE VIEW cheap AS SELECT id, name FROM books WHERE length(price) < 3;
