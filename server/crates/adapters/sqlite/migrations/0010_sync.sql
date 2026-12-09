-- The sync loop (#18): the earliest `since` of a pass that deferred mails,
-- so that the next listings reach back to them. NULL: nothing to retry.
ALTER TABLE sync_state ADD COLUMN retry_from TEXT;
