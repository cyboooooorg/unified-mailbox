-- When the mailbox last took a read state chosen from here: a listing of the
-- mailbox taken before must not undo it. Not `touched_at`, which also tells
-- the label check that the mail got its label.
ALTER TABLE mails ADD COLUMN read_set_at TEXT;
-- When the user asked for it: of two jobs that overlap, the last one asked
-- for wins, whichever writes last.
ALTER TABLE mails ADD COLUMN read_asked_at TEXT;
