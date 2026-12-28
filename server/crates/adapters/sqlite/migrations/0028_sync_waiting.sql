-- The inbox mails found by a listing that are not stored yet: the classifier
-- could not answer, the pass was full or ended, the download failed. Stored,
-- so that neither a restart nor a shorter listing passes them over in silence.
CREATE TABLE waiting_mails (
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    -- The start of the last listing that held the mail: it was received since.
    -- A complete listing that lacks it proves it gone, if it starts no later
    -- or covers the whole inbox.
    listed_since TEXT NOT NULL,
    PRIMARY KEY (account_id, provider_id)
) WITHOUT ROWID;
