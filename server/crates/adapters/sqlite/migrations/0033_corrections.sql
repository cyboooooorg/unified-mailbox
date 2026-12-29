-- Corrections made by hand (#43).

-- The category the mail had before the user first corrected it, 'unknown'
-- included; NULL with a date in corrected_at when it had none. Both are NULL
-- when the mail is not corrected.
ALTER TABLE mails ADD COLUMN corrected_from TEXT;
ALTER TABLE mails ADD COLUMN corrected_at TEXT;

-- The audit log gains the corrections (rebuild as in 0016: CHECK lists
-- cannot be altered).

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
        'spam_unconfirmed'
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
