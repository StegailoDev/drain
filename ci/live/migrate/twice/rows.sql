INSERT INTO drafts (body) SELECT 'draft ' || i FROM generate_series(1, 50) i;
INSERT INTO tickets (seat, state, grade) SELECT i % 400, CASE WHEN i % 3 > 0 THEN 'open' ELSE 'closed' END, CASE WHEN i % 4 = 0 THEN 'first' ELSE 'plain' END FROM generate_series(1, 2000) i;
INSERT INTO sales (name) SELECT 'sale ' || i FROM generate_series(1, 500) i;
INSERT INTO notes (body) SELECT 'note ' || i FROM generate_series(1, 300) i;
