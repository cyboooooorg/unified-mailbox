-- When the lock was last changed from here, or that change last taken by the
-- mailbox: a listing of the locks started before does not overrule it. Empty
-- for the mails already stored, no lock was changed from here before.
ALTER TABLE mails ADD COLUMN lock_changed_at TEXT;
