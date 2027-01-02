-- A word less, a wider number, and a stricter column with values that are changed for it.
ALTER TABLE people ALTER plan DROP DEFAULT;
ALTER TYPE plan RENAME TO plan_before;
CREATE TYPE plan AS ENUM ('free', 'pro', 'team');
ALTER TABLE people ALTER plan TYPE plan USING (CASE plan::text WHEN 'old' THEN 'free' ELSE plan::text END)::plan;
ALTER TABLE people ALTER plan SET DEFAULT 'free';
DROP TYPE plan_before;
DROP VIEW cheap;
ALTER TABLE books ALTER pages TYPE bigint, ALTER title TYPE varchar(200);
CREATE VIEW cheap AS SELECT id, title FROM books WHERE price < 100;
