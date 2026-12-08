-- Processing a mail (#22): what the classifier did, the action planned
-- for the mail and where it stands; audit gains the mail resource, its
-- three actions and the actor detail.
--
-- The pairing rule `(action IS NULL) = (action_status IS NULL)` is not a
-- CHECK: that would need a rebuild of `mails`, which other tables
-- reference. `MailRepository::insert` enforces it instead.

ALTER TABLE mails ADD COLUMN ai_outcome TEXT CHECK (ai_outcome IN (
    'classified', 'adopted', 'refused', 'truncated', 'over_budget',
    'rejected', 'failed', 'not_asked'
));
ALTER TABLE mails ADD COLUMN action TEXT CHECK (action IN (
    'none', 'junk', 'archive', 'inbox'
));
ALTER TABLE mails ADD COLUMN action_status TEXT CHECK (action_status IN (
    'pending', 'applied', 'simulated', 'failed'
));

-- The retry of pending actions scans only what is waiting.
CREATE INDEX mails_action_status ON mails (action_status)
    WHERE action_status = 'pending';

-- Rebuild of `audit` as in 0008 (CHECK lists cannot be altered).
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
        'reconnected', 'disconnected', 'classified', 'moved', 'rescued'
    )),
    -- JSON {field: [before, after]}.
    changes TEXT CHECK (changes IS NULL OR json_valid(changes)),
    -- JSON {field: value}.
    details TEXT CHECK (details IS NULL OR json_valid(details))
);

INSERT INTO audit_new (id, at, actor, actor_id, actor_label, resource, resource_id,
                       resource_label, account_id, action, changes, details)
SELECT id, at, actor, actor_id, actor_label, resource, resource_id,
       resource_label, account_id, action, changes, details
FROM audit;

DROP TABLE audit;
ALTER TABLE audit_new RENAME TO audit;

CREATE INDEX audit_at ON audit (at);
CREATE INDEX audit_resource ON audit (resource, resource_id);
CREATE INDEX audit_actor ON audit (actor, actor_id);
CREATE INDEX audit_action ON audit (action);
