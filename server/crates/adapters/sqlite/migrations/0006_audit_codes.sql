-- Audit log (#26): closed code lists, labels and a details column.
-- The old table was never written by any code, so the copy only keeps a
-- hand-made row that still fits the new lists.

CREATE TABLE audit_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at TEXT NOT NULL,
    actor TEXT NOT NULL CHECK (actor IN ('device', 'system', 'claude', 'rule', 'mailbox')),
    actor_id TEXT,
    actor_label TEXT,
    resource TEXT NOT NULL CHECK (resource IN (
        'tag', 'trusted_sender', 'device', 'pairing_code', 'setting', 'audit'
    )),
    resource_id TEXT,
    resource_label TEXT,
    -- No foreign key: the log outlives the account.
    account_id INTEGER,
    action TEXT NOT NULL CHECK (action IN (
        'created', 'updated', 'deleted', 'added', 'removed', 'paired', 'revoked', 'purged'
    )),
    -- JSON {field: [before, after]}.
    changes TEXT CHECK (changes IS NULL OR json_valid(changes)),
    -- JSON {field: value}.
    details TEXT CHECK (details IS NULL OR json_valid(details))
);

INSERT INTO audit_new (id, at, actor, actor_id, actor_label, resource, resource_id,
                       resource_label, account_id, action, changes, details)
SELECT id, at,
       CASE actor WHEN 'user' THEN 'device' ELSE actor END,
       actor_id, NULL, resource, resource_id, NULL, account_id, action,
       CASE WHEN changes IS NOT NULL AND json_valid(changes) THEN changes END,
       NULL
FROM audit
WHERE resource IN ('tag', 'trusted_sender', 'device', 'pairing_code', 'setting', 'audit')
  AND action IN ('created', 'updated', 'deleted', 'added', 'removed', 'paired', 'revoked', 'purged')
  AND actor IN ('user', 'device', 'system', 'claude', 'rule', 'mailbox');

DROP TABLE audit;
ALTER TABLE audit_new RENAME TO audit;

CREATE INDEX audit_at ON audit (at);
CREATE INDEX audit_resource ON audit (resource, resource_id);
CREATE INDEX audit_actor ON audit (actor, actor_id);
CREATE INDEX audit_action ON audit (action);
