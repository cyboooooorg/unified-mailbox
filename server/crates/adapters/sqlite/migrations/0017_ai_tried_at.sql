-- Remembering rejected classifications (#127): when a classification of
-- the mail was last rejected or given up (`ai_outcome` `rejected` or
-- `failed`), so a full resync's label check does not ask Claude again
-- before the retry delay. No backfill: rows already stored as rejected
-- or failed have no date and are asked once more.

ALTER TABLE mails ADD COLUMN ai_tried_at TEXT;
