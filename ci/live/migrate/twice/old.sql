-- What is harder on the way back, and on the way there once more.
CREATE TABLE drafts (id bigserial PRIMARY KEY, body text NOT NULL);
CREATE FUNCTION length_of(d drafts) RETURNS int LANGUAGE sql AS 'SELECT length(d.body)';
CREATE TABLE tickets (
  id bigserial PRIMARY KEY,
  seat int NOT NULL,
  state text NOT NULL,
  grade text NOT NULL DEFAULT 'plain',
  CONSTRAINT tickets_grade CHECK (state <> 'open' OR grade <> '')
);
CREATE TABLE receipts (id bigserial PRIMARY KEY, name text NOT NULL);
CREATE TABLE sales (id bigserial PRIMARY KEY, name text NOT NULL);
CREATE TABLE notes (id bigserial PRIMARY KEY, body text NOT NULL);
