-- Batched label writes (#122): a label check pass that ends with labels
-- left unwritten stores its cursor before them, and `label_walked`, the
-- last mail it walked. The next pass walks the mails up to it again only
-- for their labels, so its counters do not count them twice. No foreign
-- key, like `label_after`.

ALTER TABLE resync ADD COLUMN label_walked INTEGER;
