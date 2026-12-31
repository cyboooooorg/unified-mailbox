-- Mail ids are never given again (#302). `mails.id` was a plain INTEGER
-- PRIMARY KEY: once the mail with the highest id was deleted (the prune,
-- the removal of an account), the next mail took its id, while the audit
-- log still named the first one by it. AUTOINCREMENT cannot be added to a
-- table, so `mails` is rebuilt as in 0021.
--
-- `mail_moves` references `mails` with ON DELETE CASCADE: `Store::open`
-- runs the migrator with foreign keys off, so dropping `mails` deletes
-- none of its rows, and the ids are copied, so they still point at the
-- same mails, as does `mails_fts`. The columns keep their order. The
-- indexes and triggers, dropped with the table, are recreated as they
-- were.

CREATE TABLE mails_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    -- Message-ID: stable across moves (Outlook ids change on every move).
    message_key TEXT,
    thread_id TEXT,

    received_at TEXT NOT NULL,
    -- NULL when the From header holds no address that parses (spam).
    sender TEXT,
    sender_name TEXT,
    recipients TEXT NOT NULL DEFAULT '[]',
    subject TEXT NOT NULL DEFAULT '',
    dmarc_passed INTEGER NOT NULL DEFAULT 0 CHECK (dmarc_passed IN (0, 1)),

    -- Text part, cut to 50,000 characters; NULL until fetched.
    body TEXT CHECK (length(body) <= 50000),

    location TEXT NOT NULL
        CHECK (location IN ('inbox', 'archive', 'junk', 'trash', 'sent', 'folder')),
    folder_path TEXT,
    -- Where the mail was first seen: 'sent' for a mail the user sent.
    source TEXT NOT NULL CHECK (source IN ('inbox', 'junk', 'sent')),
    -- NULL: unknown.
    is_read INTEGER CHECK (is_read IN (0, 1)),
    locked INTEGER NOT NULL DEFAULT 0 CHECK (locked IN (0, 1)),
    -- The lock last seen in the mailbox; the mailbox wins when it differs.
    locked_remote INTEGER NOT NULL DEFAULT 0 CHECK (locked_remote IN (0, 1)),
    gone_since TEXT,

    review TEXT CHECK (review IN ('rescued', 'confirmed')),
    -- Written by the code with `review`; the confirmed-spam purge delay
    -- counts from it.
    review_at TEXT,

    -- A tag key, 'unknown' for Category::Unknown, NULL when not classified.
    category TEXT,
    priority TEXT CHECK (priority IN ('high', 'normal', 'low')),
    needs_reply INTEGER NOT NULL DEFAULT 0 CHECK (needs_reply IN (0, 1)),
    is_phishing INTEGER NOT NULL DEFAULT 0 CHECK (is_phishing IN (0, 1)),
    spam_confidence INTEGER CHECK (spam_confidence BETWEEN 0 AND 100),
    summary TEXT,
    reason TEXT,
    classified_at TEXT,
    model TEXT,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    billing TEXT CHECK (billing IN ('api', 'batch', 'subscription')),

    -- 0009: what the classifier did, the action planned and where it
    -- stands. `(action IS NULL) = (action_status IS NULL)` stays enforced
    -- by `MailRepository::insert`, not by a CHECK: adding one here could
    -- fail on rows stored before.
    ai_outcome TEXT CHECK (ai_outcome IN (
        'classified', 'adopted', 'refused', 'truncated', 'over_budget',
        'rejected', 'failed', 'not_asked'
    )),
    action TEXT CHECK (action IN (
        'none', 'junk', 'archive', 'inbox'
    )),
    action_status TEXT CHECK (action_status IN (
        'pending', 'applied', 'simulated', 'failed'
    )),
    -- 0012: when the server last moved the mail itself.
    touched_at TEXT,
    -- 0017: when a classification was last rejected or given up.
    ai_tried_at TEXT,
    -- 0023: the tries of a pending action, and when the next one is due.
    action_attempts INTEGER NOT NULL DEFAULT 0 CHECK (action_attempts >= 0),
    action_retry_at TEXT,
    -- 0024: the passes in a row in which the provider refused the lock.
    lock_tries INTEGER NOT NULL DEFAULT 0 CHECK (lock_tries >= 0),
    -- 0026, 0030, 0031: see each migration.
    read_set_at TEXT,
    read_asked_at TEXT,
    moved_at TEXT,
    lock_changed_at TEXT,
    -- 0032: who asked for the planned action.
    action_origin TEXT CHECK (action_origin IN ('claude_decision', 'mute')),
    -- 0033 to 0035: see each migration.
    corrected_from TEXT,
    corrected_at TEXT,
    left_out INTEGER NOT NULL DEFAULT 0 CHECK (left_out IN (0, 1)),
    settled INTEGER NOT NULL DEFAULT 0 CHECK (settled IN (0, 1)),

    UNIQUE (account_id, provider_id),
    CHECK ((location = 'folder') = (folder_path IS NOT NULL AND folder_path <> '')),
    CHECK (folder_path IS NULL OR folder_path <> ''),
    CHECK ((review IS NULL) = (review_at IS NULL))
);

INSERT INTO mails_new (
    id, account_id, provider_id, message_key, thread_id,
    received_at, sender, sender_name, recipients, subject, dmarc_passed,
    body,
    location, folder_path, source, is_read, locked, locked_remote, gone_since,
    review, review_at,
    category, priority, needs_reply, is_phishing, spam_confidence, summary, reason,
    classified_at, model, input_tokens, output_tokens, billing,
    ai_outcome, action, action_status, touched_at, ai_tried_at,
    action_attempts, action_retry_at, lock_tries, read_set_at, read_asked_at,
    moved_at, lock_changed_at, action_origin, corrected_from, corrected_at,
    left_out, settled
)
SELECT
    id, account_id, provider_id, message_key, thread_id,
    received_at, sender, sender_name, recipients, subject, dmarc_passed,
    body,
    location, folder_path, source, is_read, locked, locked_remote, gone_since,
    review, review_at,
    category, priority, needs_reply, is_phishing, spam_confidence, summary, reason,
    classified_at, model, input_tokens, output_tokens, billing,
    ai_outcome, action, action_status, touched_at, ai_tried_at,
    action_attempts, action_retry_at, lock_tries, read_set_at, read_asked_at,
    moved_at, lock_changed_at, action_origin, corrected_from, corrected_at,
    left_out, settled
FROM mails;

DROP TABLE mails;
ALTER TABLE mails_new RENAME TO mails;

-- The next id comes after every id still written somewhere without a
-- foreign key, not only after those copied: a mail deleted before this
-- migration keeps its id too. The row the copy wrote is replaced.
DELETE FROM sqlite_sequence WHERE name = 'mails';
INSERT INTO sqlite_sequence (name, seq)
SELECT 'mails', coalesce(max(id), 0) FROM (
    SELECT max(id) AS id FROM mails
    UNION ALL
    SELECT max(CAST(resource_id AS INTEGER)) FROM audit WHERE resource = 'mail'
    UNION ALL
    SELECT max(label_after) FROM resync
    UNION ALL
    SELECT max(label_walked) FROM resync
    UNION ALL
    SELECT max(label_blocked_mail) FROM resync
    UNION ALL
    SELECT max(mail_id) FROM resync_label_failed
);

CREATE INDEX mails_message_key ON mails (account_id, message_key)
    WHERE message_key IS NOT NULL;
CREATE INDEX mails_thread ON mails (account_id, thread_id, received_at);
CREATE INDEX mails_location ON mails (location, received_at);
CREATE INDEX mails_received ON mails (received_at);
CREATE INDEX mails_sender ON mails (sender COLLATE NOCASE);
CREATE INDEX mails_category ON mails (category);
-- The retry of pending actions scans only what is waiting.
CREATE INDEX mails_action_status ON mails (action_status)
    WHERE action_status = 'pending';
-- The known-sender check looks for the sent mails that name an address
-- among their recipients: it reads only those, not the whole table.
CREATE INDEX mails_sent ON mails (source) WHERE source = 'sent';
CREATE INDEX mails_list ON mails (
    received_at, id, location, folder_path, account_id, category, is_phishing,
    is_read, locked, gone_since, ai_outcome, sender, left_out, thread_id
);
CREATE INDEX mails_to_reply ON mails (
    received_at, account_id, thread_id, location, source, category, is_phishing
) WHERE needs_reply = 1 AND settled = 0;
CREATE INDEX mails_waiting ON mails (received_at, account_id, thread_id, location)
WHERE source = 'sent' AND settled = 0;

CREATE TRIGGER mails_fts_insert AFTER INSERT ON mails BEGIN
    INSERT INTO mails_fts (rowid, subject, sender, sender_name, body, summary)
    VALUES (new.id, new.subject, new.sender, new.sender_name, new.body, new.summary);
END;

CREATE TRIGGER mails_fts_delete AFTER DELETE ON mails BEGIN
    INSERT INTO mails_fts (mails_fts, rowid, subject, sender, sender_name, body, summary)
    VALUES ('delete', old.id, old.subject, old.sender, old.sender_name, old.body, old.summary);
END;

CREATE TRIGGER mails_fts_update
AFTER UPDATE OF subject, sender, sender_name, body, summary ON mails BEGIN
    INSERT INTO mails_fts (mails_fts, rowid, subject, sender, sender_name, body, summary)
    VALUES ('delete', old.id, old.subject, old.sender, old.sender_name, old.body, old.summary);
    INSERT INTO mails_fts (rowid, subject, sender, sender_name, body, summary)
    VALUES (new.id, new.subject, new.sender, new.sender_name, new.body, new.summary);
END;
