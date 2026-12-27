-- The mail list in its order, with every column it filters on: a mail left
-- out is never read, body included. `folder_path` to `gone_since` are only
-- there for that. A new filter of the list adds its column here.
CREATE INDEX mails_list ON mails (
    received_at, id, location, folder_path, account_id, category, is_phishing,
    is_read, locked, gone_since
);
