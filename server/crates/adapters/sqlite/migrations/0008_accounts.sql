-- Account management (#17): ids never reused (AUTOINCREMENT), the
-- per-account history switch and the removal marker; audit gains the
-- account codes.
--
-- `mails`, `muted_threads` and `sync_state` reference `accounts` with
-- ON DELETE CASCADE: dropping the old table with foreign keys on would
-- empty them. sqlx runs this file inside a transaction, where
-- `PRAGMA foreign_keys` is ignored, so `Store::open` turns foreign keys
-- off around the migrator, runs `PRAGMA foreign_key_check` and turns
-- them back on. With `legacy_alter_table` off (the default), the rename
-- keeps the other tables' references to `accounts`.

CREATE TABLE accounts_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    provider TEXT NOT NULL CHECK (provider IN ('gmail', 'outlook', 'imap')),
    email TEXT NOT NULL CHECK (email = lower(email)),
    -- Encrypted secret; NULL when the account must be reconnected.
    credentials BLOB,
    created_at TEXT NOT NULL,
    last_sync_at TEXT,
    last_error TEXT,
    history_enabled INTEGER NOT NULL DEFAULT 0 CHECK (history_enabled IN (0, 1)),
    -- NULL unless a removal has started.
    removing_at TEXT,
    UNIQUE (provider, email)
);

INSERT INTO accounts_new (id, provider, email, credentials, created_at, last_sync_at, last_error)
SELECT id, provider, email, credentials, created_at, last_sync_at, last_error
FROM accounts;

DROP TABLE accounts;
ALTER TABLE accounts_new RENAME TO accounts;

CREATE TABLE audit_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at TEXT NOT NULL,
    actor TEXT NOT NULL CHECK (actor IN ('device', 'system', 'claude', 'rule', 'mailbox')),
    actor_id TEXT,
    actor_label TEXT,
    resource TEXT NOT NULL CHECK (resource IN (
        'tag', 'trusted_sender', 'device', 'pairing_code', 'setting', 'audit', 'account'
    )),
    resource_id TEXT,
    resource_label TEXT,
    -- No foreign key: the log outlives the account.
    account_id INTEGER,
    action TEXT NOT NULL CHECK (action IN (
        'created', 'updated', 'deleted', 'added', 'removed', 'paired', 'revoked', 'purged',
        'reconnected', 'disconnected'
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
