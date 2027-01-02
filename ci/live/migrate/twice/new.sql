-- The type of a function goes with its table, a default hides what a row had, an index
-- forbids what was allowed, rows refer to those that the step makes, and a view takes
-- the name of an old table.
DROP FUNCTION length_of(drafts);
DROP TABLE drafts;
ALTER TABLE tickets DROP grade;
CREATE UNIQUE INDEX tickets_one_open ON tickets (seat) WHERE state = 'open';
ALTER TABLE sales ADD receipt bigint NOT NULL REFERENCES receipts;
CREATE TABLE stamps (id bigserial PRIMARY KEY, receipt bigint NOT NULL REFERENCES receipts);
ALTER TABLE notes RENAME TO old_notes;
CREATE VIEW notes AS SELECT id, upper(body) AS body FROM old_notes;
