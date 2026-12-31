-- The mail list by conversation (#39): `thread_id` joins the index that holds
-- every column the list filters or groups on (0025).

DROP INDEX mails_list;
CREATE INDEX mails_list ON mails (
    received_at, id, location, folder_path, account_id, category, is_phishing,
    is_read, locked, gone_since, ai_outcome, sender, left_out, thread_id
);
