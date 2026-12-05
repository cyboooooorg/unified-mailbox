-- Monthly spend of the classifier (#21), one row per UTC month, kept.
-- Not in `settings`: that table holds the user's audited settings, and
-- this one is written by the server on every classification.

CREATE TABLE classifier_spend (
    month TEXT PRIMARY KEY
        CHECK (month GLOB '[0-9][0-9][0-9][0-9]-[0-1][0-9]'),
    nanodollars INTEGER NOT NULL DEFAULT 0 CHECK (nanodollars >= 0),
    warned_at TEXT,
    reached_at TEXT,
    updated_at TEXT NOT NULL
);
