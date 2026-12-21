ALTER TABLE accounts ADD COLUMN history_run_at TEXT;
ALTER TABLE accounts ADD COLUMN history_done_at TEXT;
ALTER TABLE accounts ADD COLUMN history_error TEXT;
ALTER TABLE accounts ADD COLUMN history_indexed INTEGER NOT NULL DEFAULT 0;
