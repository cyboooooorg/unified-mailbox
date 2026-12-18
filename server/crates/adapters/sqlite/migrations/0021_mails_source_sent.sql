-- Indexing sent mail (#30): `source` accepts 'sent', for the mails the
-- sync stores from the Sent folder without classifying them. A CHECK
-- list cannot be altered, so `mails` is rebuilt, following SQLite's
-- table rebuild procedure as 0008 does for `accounts`.
--
-- No table references `mails` (`mails_fts` is an external content
-- table that names it, not a foreign key), so no reference is
-- rewritten. `mails` itself references `accounts` with ON DELETE
-- CASCADE: `Store::open` runs the migrator with foreign keys off and
-- runs `PRAGMA foreign_key_check` after it.
--
-- The columns keep their order: those of 0001, then `ai_outcome`,
-- `action`, `action_status` (0009), `touched_at` (0012) and
-- `ai_tried_at` (0017). The ids are copied, so `mails_fts` still
-- points at the same rows and is not rebuilt. Dropping `mails` drops
-- its indexes and triggers: they are recreated as they were, plus
-- `mails_sent`, a partial index on the sent mails.

CREATE TABLE mails_new (
    id INTEGER PRIMARY KEY,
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
    ai_outcome, action, action_status, touched_at, ai_tried_at
)
SELECT
    id, account_id, provider_id, message_key, thread_id,
    received_at, sender, sender_name, recipients, subject, dmarc_passed,
    body,
    location, folder_path, source, is_read, locked, locked_remote, gone_since,
    review, review_at,
    category, priority, needs_reply, is_phishing, spam_confidence, summary, reason,
    classified_at, model, input_tokens, output_tokens, billing,
    ai_outcome, action, action_status, touched_at, ai_tried_at
FROM mails;

DROP TABLE mails;
ALTER TABLE mails_new RENAME TO mails;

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

-- The search index triggers of 0001, unchanged.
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
