-- When the user last marked the mail read or unread from here: a listing
-- of the mailbox taken before must not undo it. Not `touched_at`, which
-- also tells the label check that the mail got its label.
ALTER TABLE mails ADD COLUMN read_set_at TEXT;
