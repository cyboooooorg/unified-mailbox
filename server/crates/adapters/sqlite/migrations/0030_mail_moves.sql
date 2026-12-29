-- The mails the user moved by hand, and where they were, for Undo. A row
-- lives as long as its job and its mail.

-- When the user last moved the mail: a listing started before does not
-- overrule it. Not `touched_at`, which also says that a tag was written.
ALTER TABLE mails ADD COLUMN moved_at TEXT;

CREATE TABLE move_jobs (
    job_id INTEGER PRIMARY KEY REFERENCES jobs (id) ON DELETE CASCADE,
    target TEXT NOT NULL CHECK (target IN ('archive', 'inbox', 'junk', 'trash')),
    -- When the user took it back; once only.
    undone_at TEXT
);

CREATE TABLE mail_moves (
    job_id INTEGER NOT NULL REFERENCES move_jobs (job_id) ON DELETE CASCADE,
    mail_id INTEGER NOT NULL REFERENCES mails (id) ON DELETE CASCADE,
    state TEXT NOT NULL CHECK (state IN (
        'waiting', 'moving', 'moved', 'skipped', 'failed', 'undone', 'dropped'
    )),
    -- Where the mail was, known once it moved.
    from_location TEXT,
    from_folder TEXT,
    from_review TEXT CHECK (from_review IN ('rescued', 'confirmed')),
    from_review_at TEXT,
    PRIMARY KEY (job_id, mail_id),
    CHECK (state NOT IN ('moved', 'undone') OR from_location IS NOT NULL),
    CHECK ((from_review IS NULL) = (from_review_at IS NULL))
) WITHOUT ROWID;

-- For the removal of a mail.
CREATE INDEX mail_moves_mail ON mail_moves (mail_id);
