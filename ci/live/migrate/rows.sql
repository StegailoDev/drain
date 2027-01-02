-- :books rows in the first form.
INSERT INTO users (name, plan) SELECT 'user ' || i, (ARRAY['free', 'pro', 'old']::plan[])[1 + i % 3] FROM generate_series(1, 1000) i;
INSERT INTO books (name, price, state, junk, code)
  SELECT 'book ' || i, (i % 500 + 0.5)::numeric(12,2)::text, CASE WHEN i % 7 > 0 THEN 'used' END,
    CASE WHEN i % 5 = 0 THEN 'junk ' || i END, 'c' || i FROM generate_series(1, :books) i;
INSERT INTO visits (at, book, note) SELECT '2026-01-01'::timestamptz + i * interval '1 second', i, 'note ' || i FROM generate_series(1, 1000) i;
ANALYZE;
