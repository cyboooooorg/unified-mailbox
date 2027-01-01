-- The pattern a job began to trust before it moved the mails of that sender:
-- its undo stops trusting it. NULL for any other move, and when the pattern
-- was trusted before.
ALTER TABLE move_jobs ADD COLUMN trusted TEXT;
