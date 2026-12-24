-- Writes the provider always refuses (#191). The label check stores the
-- mail its last blocked pass stopped at and the passes in a row that
-- stopped there; both go with the run, and there is no foreign key, like
-- `label_after`. The lock mirror has no run: each mail counts the passes
-- in which its lock was refused.

ALTER TABLE resync ADD COLUMN label_blocked_mail INTEGER;
ALTER TABLE resync ADD COLUMN label_blocked_passes INTEGER NOT NULL DEFAULT 0
    CHECK (label_blocked_passes >= 0);
ALTER TABLE mails ADD COLUMN lock_push_tries INTEGER NOT NULL DEFAULT 0
    CHECK (lock_push_tries >= 0);
