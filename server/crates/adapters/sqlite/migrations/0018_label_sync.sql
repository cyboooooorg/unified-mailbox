-- Label sync (#33): a full resync can be asked to also check the labels
-- of the whole index, not only the sync window. `sync_labels` is the
-- request (kept once true, cleared like `classify`); `run_sync_labels`
-- is what the run in progress was started with.

ALTER TABLE resync ADD COLUMN sync_labels INTEGER NOT NULL DEFAULT 0
    CHECK (sync_labels IN (0, 1));
ALTER TABLE resync ADD COLUMN run_sync_labels INTEGER NOT NULL DEFAULT 0
    CHECK (run_sync_labels IN (0, 1));
