-- Label check failures (#158): the mails of the run in progress whose
-- labels could not be written, kept sorted by id so the next pass counts
-- them once. It is cleared when the run ends or a new one starts, and goes
-- with its account. No foreign key on `mail_id`, like `label_after`.

CREATE TABLE resync_label_failed (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    mail_id INTEGER NOT NULL,
    PRIMARY KEY (account_id, mail_id)
) WITHOUT ROWID;
