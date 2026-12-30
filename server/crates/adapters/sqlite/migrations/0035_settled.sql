-- What is still expected of a conversation (#39).

-- 1 when the user said that nothing more is expected of the conversation up
-- to this mail.
ALTER TABLE mails ADD COLUMN settled INTEGER NOT NULL DEFAULT 0 CHECK (settled IN (0, 1));

-- The mails that may be to reply, and the sent ones that may wait for a
-- reply: few, whatever the size of the mailbox. Each index holds what its
-- query reads, apart from the recipients.
CREATE INDEX mails_to_reply ON mails (
    received_at, account_id, thread_id, location, source, category, is_phishing
) WHERE needs_reply = 1 AND settled = 0;
CREATE INDEX mails_waiting ON mails (received_at, account_id, thread_id, location)
WHERE source = 'sent' AND settled = 0;

-- The audit log gains the two actions (rebuild as in 0034).

CREATE TABLE audit_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at TEXT NOT NULL,
    actor TEXT NOT NULL CHECK (actor IN ('device', 'system', 'claude', 'rule', 'mailbox')),
    actor_id TEXT,
    actor_label TEXT,
    -- JSON {field: value}: facts about the actor, such as the model.
    actor_detail TEXT CHECK (actor_detail IS NULL OR json_valid(actor_detail)),
    resource TEXT NOT NULL CHECK (resource IN (
        'tag', 'trusted_sender', 'device', 'pairing_code', 'setting', 'audit', 'account',
        'mail'
    )),
    resource_id TEXT,
    resource_label TEXT,
    -- No foreign key: the log outlives the account.
    account_id INTEGER,
    action TEXT NOT NULL CHECK (action IN (
        'created', 'updated', 'deleted', 'added', 'removed', 'paired', 'revoked', 'purged',
        'reconnected', 'disconnected', 'classified', 'moved', 'rescued', 'locked', 'unlocked',
        'pruned', 'classification_abandoned', 'muted', 'unmuted',
        'corrected', 'phishing_flagged', 'phishing_cleared', 'spam_confirmed',
        'spam_unconfirmed', 'left_out', 'counted_again', 'settled', 'unsettled'
    )),
    -- JSON {field: [before, after]}.
    changes TEXT CHECK (changes IS NULL OR json_valid(changes)),
    -- JSON {field: value}.
    details TEXT CHECK (details IS NULL OR json_valid(details))
);

INSERT INTO audit_new (id, at, actor, actor_id, actor_label, actor_detail, resource,
                       resource_id, resource_label, account_id, action, changes, details)
SELECT id, at, actor, actor_id, actor_label, actor_detail, resource,
       resource_id, resource_label, account_id, action, changes, details
FROM audit;

DROP TABLE audit;
ALTER TABLE audit_new RENAME TO audit;

CREATE INDEX audit_at ON audit (at);
CREATE INDEX audit_resource ON audit (resource, resource_id);
CREATE INDEX audit_actor ON audit (actor, actor_id);
CREATE INDEX audit_action ON audit (action);
