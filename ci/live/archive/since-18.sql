-- PostgreSQL 18 and later.
CREATE TABLE newest (id uuid PRIMARY KEY DEFAULT uuidv7(), n integer CONSTRAINT n_is_there NOT NULL, twice integer GENERATED ALWAYS AS (n * 2) VIRTUAL);
INSERT INTO newest (n) VALUES (1), (2);
