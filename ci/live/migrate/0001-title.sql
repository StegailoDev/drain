-- The same column under another name, another type, and one that is needed from now on.
DROP VIEW cheap;
ALTER TABLE books RENAME name TO title;
ALTER TABLE books ALTER price TYPE numeric(12,2) USING price::numeric;
ALTER TABLE books ADD owner bigint NOT NULL REFERENCES users;
CREATE VIEW cheap AS SELECT id, title FROM books WHERE price < 100;
CREATE INDEX books_owner ON books (owner);
