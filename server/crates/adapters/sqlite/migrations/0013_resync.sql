ALTER TABLE jobs ADD COLUMN counters TEXT;

CREATE TABLE resync (
    account_id INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    requested_at TEXT,
    classify INTEGER NOT NULL DEFAULT 0 CHECK (classify IN (0, 1)),
    started_at TEXT,
    inventoried_at TEXT,
    last_done_at TEXT
);
