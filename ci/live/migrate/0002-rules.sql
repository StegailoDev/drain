-- Rules for what is there already, and a column and a table less.
ALTER TABLE books ALTER state SET DEFAULT 'new', ALTER state SET NOT NULL;
ALTER TABLE books ADD CONSTRAINT books_price CHECK (price >= 0);
ALTER TABLE books ADD CONSTRAINT books_code_key UNIQUE (code);
ALTER TABLE books DROP junk;
DROP TABLE visits;
