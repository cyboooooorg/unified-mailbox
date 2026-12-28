-- `sender` joins the filters of the mail list, and is what the statistics
-- group by: the index holds every column the list filters on (0025).
DROP INDEX mails_list;
CREATE INDEX mails_list ON mails (
    received_at, id, location, folder_path, account_id, category, is_phishing,
    is_read, locked, gone_since, ai_outcome, sender
);
