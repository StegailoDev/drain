-- PostgreSQL 18 and later.
CREATE TABLE newest (
  id uuid PRIMARY KEY DEFAULT uuidv7(),
  n integer CONSTRAINT n_is_there NOT NULL,
  twice integer GENERATED ALWAYS AS (n * 2) VIRTUAL,
  room integer, during tstzrange,
  UNIQUE (room, during WITHOUT OVERLAPS),
  CHECK (n > 0) NOT ENFORCED
);
