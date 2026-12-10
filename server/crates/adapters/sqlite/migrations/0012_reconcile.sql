-- Webmail reconciliation (#29): when the server last moved a mail itself
-- (`record_action`). Reconciliation leaves a row alone when it was touched
-- since its listing began, so a server write racing it wins.

ALTER TABLE mails ADD COLUMN touched_at TEXT;
