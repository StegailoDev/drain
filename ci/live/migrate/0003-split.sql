-- A table of its own for what was in a column, with SQL that fills it, and another name.
CREATE TABLE tags (
  book bigint NOT NULL REFERENCES books ON DELETE CASCADE,
  tag text NOT NULL,
  PRIMARY KEY (book, tag)
);
ALTER TABLE users RENAME TO people;
ALTER TABLE people ALTER name TYPE text;
ALTER TABLE books ADD pages integer NOT NULL DEFAULT 0;
