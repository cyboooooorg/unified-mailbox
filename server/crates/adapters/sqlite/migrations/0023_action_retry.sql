-- Retrying an action that failed for now (#182): the failures so far, and
-- the time before which a `pending` action is not tried again. NULL: due
-- at once, as for the rows a crash left `pending`. No backfill: rows
-- already `failed` do not say why, and stay as they are.

ALTER TABLE mails ADD COLUMN action_attempts INTEGER NOT NULL DEFAULT 0
    CHECK (action_attempts >= 0);
ALTER TABLE mails ADD COLUMN action_retry_at TEXT;
