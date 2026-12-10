-- The label check's cursor: the id of the last mail the check of the run
-- in progress handled. No foreign key: a deleted mail keeps its id's
-- place in the walk.
ALTER TABLE resync ADD COLUMN label_after INTEGER;
