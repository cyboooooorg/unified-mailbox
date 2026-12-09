-- The sync loop (#27): when a folder's listing failed to cover its
-- window, the time the next listing starts from. NULL: nothing to retry.
ALTER TABLE sync_state ADD COLUMN retry_from TEXT;
