-- Removing gone mails from the index: audit gains the `pruned` action
-- (rebuild as in 0011: CHECK lists cannot be altered), and `resync`
-- keeps how the last prune ended and the account's pruned total.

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
        'pruned'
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

-- How the last prune ended, all NULL until a run writes one. Columns,
-- not JSON, for the CHECK on the status.
ALTER TABLE resync ADD COLUMN prune_status TEXT
    CHECK (prune_status IN ('done', 'suspended', 'skipped'));
ALTER TABLE resync ADD COLUMN prune_at TEXT;
ALTER TABLE resync ADD COLUMN prune_kept INTEGER;
ALTER TABLE resync ADD COLUMN prune_missing INTEGER;
ALTER TABLE resync ADD COLUMN prune_removed INTEGER;
ALTER TABLE resync ADD COLUMN prune_waiting INTEGER;
-- The number of missing mails the user confirmed for a suspended prune.
ALTER TABLE resync ADD COLUMN prune_accepted INTEGER;
-- Rows removed over the account's life, counted in each removal's own
-- transaction.
ALTER TABLE resync ADD COLUMN pruned_total INTEGER NOT NULL DEFAULT 0;
