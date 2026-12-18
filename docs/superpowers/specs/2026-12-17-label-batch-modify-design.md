# Batched label writes

Issue #122, deferred from the full resync spec
(`2026-12-10-full-resync-design.md`, #111). It changes how the label
check (#131) and the label sync (#33, spec
`2026-12-17-label-sync-design.md`) write the labels they re-apply.

Branch `perf/label-batch-modify`. Closes #122.

## Intent

The label check re-applies a missing or disagreeing `Mailbot/<tag>`
label one mail at a time: `MailProvider::set_tag`, one Gmail
`messages.modify` (5 quota units) per mail, at most 500 per pass and
account. A mailbox with thousands of mails to relabel (labels removed
by hand, a mailbox migrated from another tool, a label sync after many
category changes) needs many passes and spends most of its quota on
writes. Gmail's `users.messages.batchModify` writes up to 1,000 mails
in one call for 50 units. Grouping the writes per tag cuts the quota
and the number of passes, with no change to what gets written.

## Goals

- The label check and the label sync write their re-applied labels in
  groups, one group per tag, through a new port method
  `MailProvider::set_tag_many`.
- Gmail implements it with `batchModify`.
- Every per-mail guard of today still runs right before the write.
- Counters keep their meaning: `labeled`, `relabeled`, `label_failed`,
  `simulated`.
- The cap rises from 500 to 5,000 written labels per pass and account.

## Non-goals

- The limits of the label listing (`tagged()`): several live labels per
  mail and the cut at 100,000 mails stay in #156. They concern reading,
  not writing.
- The label written right after a classifier call (the `classify` path
  of the label check, and `mails/apply.rs` in the mail pipeline) stays a
  single `set_tag`: it is paced by Claude, so a group would save
  nothing.
- Other single-mail writes (`move_to`, `set_locked`, `set_read`) are
  unchanged.
- Outlook and IMAP: they have no provider yet. The port method has a
  default that loops over `set_tag`; their adapters may override it
  (Graph `$batch`, IMAP `UID STORE` over a set) when they come (#27,
  #28).
- No API change: no new route, DTO, counter or SSE event. Only the
  description of `POST /api/v1/sync/resync` changes (its cap of 500
  becomes 5,000), regenerated into `api/openapi.json` and the client's
  types.

## Anti-goals

- A label written on a mail that the per-mail guards would have skipped:
  a mail gone, pending, in the trash, whose category changed, or touched
  since the listing.
- A stored cursor that passes a mail whose write is not settled: a pass
  that is killed, stopped or ended must not lose a pending write.
- A write that removes the lock label or touches anything but the tool's
  tag labels.
- A pass that holds the account for long or exceeds the per-user quota.

## Mailbot's behavior (reference)

Mailbot made no batch call: "Gmail errors: `num_retries=4`; no quota
accounting, no batch call" (`2026-12-10-full-resync-design.md`, Mailbot
reference). Its label sync wrote every label in one go, one call per
mail. There is no Mailbot behavior to port; the reference is this
repository's current behavior (`set_tag` in
`server/crates/adapters/gmail/src/provider.rs`, `LabelCheck::label` in
`server/crates/application/src/sync/label_check.rs`).

## Approaches

Decided with the user on 2026-12-17, one question at a time.

1. **Port shape.**
   - Chosen: a port method `set_tag_many(ids, tag)` with a default
     implementation looping over `set_tag`; Gmail overrides it with
     `batchModify`. The label check sees the group, so its cursor, cap
     and counters follow what was really written.
   - Rejected: grouping hidden in the Gmail adapter (`set_tag` queues
     the write, the adapter flushes later). The port stays as is, but the
     caller believes a mail written that is not, which breaks counting,
     resumption and the cursor.
2. **Per-mail guards.**
   - Chosen: re-read each row (`label_target`) when the group is flushed,
     right before the call, with the same conditions as today. The
     guarantee stays "read right before the write".
   - Rejected: check only when the mail enters the buffer. Simpler, but a
     mail reclassified or moved in between would get a stale label; in
     `classify` mode, classifier calls can stand between the two.
3. **A failed group.** `batchModify` answers 204 with no per-mail
   detail, and its behavior on an id that no longer exists is not
   documented.
   - Chosen:
     - success counts every mail of the group;
     - `Reconnect` or `Unavailable` ends the pass as today, nothing
       counted for that group;
     - any other error retries the group mail by mail with `set_tag`,
       so the faulty mail counts `label_failed` and the others are
       written.
   - Rejected: count the whole group `label_failed` with no retry.
     Cheaper, but one bad mail would lose up to 1,000 writes for the
     pass.
4. **Group size and cap.**
   - Chosen: groups of at most 1,000 ids (Gmail's limit), and a cap of
     5,000 written labels per pass. The cap of 500 was a quota budget
     (500 × 5 = 2,500 units); grouped, 5,000 writes cost at most about
     the same.
   - Rejected: keeping 500 (quota saved, but as many passes); no cap (a
     large mailbox could hold the account and its quota for long).
5. **Removing the other tag labels.** One `batchModify` carries one
   `addLabelIds` and one `removeLabelIds` for all its ids. A group for
   tag K adds `Mailbot/K` and removes every other tag label, like
   `set_tag` today; the lock label is never touched. Agreed with the
   user as the one sensible way.
6. **Counters of rows walked again** (decided after the branch review).
   A rewind (below) makes the next pass walk rows the cut pass already
   counted, so `unclassified` and fetch `label_failed` would count
   twice.
   - Chosen: the checkpoint also stores how far the walk went
     (`label_walked`); the rows up to it are replayed, doing only their
     pending relabel and counting nothing else. Counters stay exact, at
     the cost of a migration.
   - Rejected: documenting the overcount as a known limit (contradicts
     "counters keep their meaning"; outages and restarts are common on a
     large sync); flushing when the oldest buffered row is a page behind
     (bounds the overcount without removing it, and costs quota on a
     sparse mailbox).

## Decisions

### Kept from Mailbot

- Nothing specific: Mailbot did not group writes. Its invariants hold:
  no deletion, the code decides every write from the stored category.

### Changed from Mailbot

- Re-applied labels are written in groups of up to 1,000 mails per tag
  (Mailbot: one call per mail).
- The cap of a pass is 5,000 written labels (this repository: 500;
  Mailbot: none).

### Dropped

- Nothing.

## Design

### `ports`

`MailProvider` gains:

```rust
/// Sets `tag` on every mail of `ids`, replacing any other tag of the
/// tool on them, as `set_tag` does for one mail. All or nothing as far
/// as the caller knows: an error says nothing about which mails were
/// written, and the caller may retry them one by one. Empty `ids`:
/// `Ok(())` with no call. The default loops over `set_tag` and stops
/// at the first error.
async fn set_tag_many(
    &self,
    ids: &[ProviderMailId],
    tag: &TagKey,
) -> Result<(), MailProviderError> {
    for id in ids {
        self.set_tag(id, Some(tag)).await?;
    }
    Ok(())
}
```

It takes `&TagKey`, not `Option`: the label check never writes "no tag",
so that case has no caller. Any number of ids is accepted; splitting
into the provider's limit is the adapter's job.

### `gmail`

- `set_tag_many` computes the label ids as `set_tag` does: `add` is
  `labels.ensure("Mailbot/<key>")`, `remove` is every tag label from
  `labels.tag_labels()` except the added one. The lock label
  (`Mailbot/Verrouillé`) has no tag key, so it is never in `remove`.
  Factor the computation out of `set_tag` so both share it.
- Empty `ids`: `Ok(())`, no call (not even `labels.ensure`).
- Each id goes through the same check as `path_id` (alphanumeric, `-`,
  `_`); a bad id fails the call with `NotFound` before any request, so
  the caller's per-mail retry isolates it, as today.
- The ids are split into chunks of at most 1,000 (`BATCH_LIMIT`). Each
  chunk is one `POST gmail/v1/users/me/messages/batchModify` with body
  `{"ids": [...], "addLabelIds": [...], "removeLabelIds": [...]}`. The
  chunks are sent in order; the first error is returned and the next
  chunks are not sent.
- The request is idempotent (`idempotent: true`): the HTTP client
  already retries 429, `rateLimitExceeded` and 500/502/503/504, and maps
  the other errors as for `modify` (`error.rs`, `gmail_failure`). The
  204 empty body is already read as `Value::Null`.

### `application`: the label check

`server/crates/application/src/sync/label_check.rs`.

- `RELABEL_PER_PASS` becomes 5,000.
- **Buffer.** `relabel` (label check and label sync) no longer writes.
  After its current checks (tag still live, `Mode::applies`, cap), it
  appends the row to a per-tag buffer: the `MailId`, the tag, and
  whether it is a replacement (`relabeled`) or not (`labeled`). The row
  is passed (`Step::Next`). The buffer lives in the `Run` and spans
  pages.
- **Cap.** The cap check counts buffered rows too: when
  `relabels + buffered >= RELABEL_PER_PASS` at a row to relabel, the
  buffer is flushed first; if `relabels` still reaches the cap after the
  flush (failures and skipped rows freed no room), the row is not passed
  and the walk returns `Step::Stop`, as today. Only successful writes
  count, as today.
- **Flush.** A flush handles each tag's buffer in turn:
  1. Re-read every buffered row with `mails.label_target(id)` and drop
     the ones the guards of today's `label()` skip: `gone`, `pending`,
     `Location::Trash`, `category != Some(Category::Tag(key))`, or
     touched since `listed_at`. A dropped row counts nothing, as today.
  2. Call `provider.set_tag_many(provider_ids, key)` for the rest.
  3. On `Ok`: each mail counts `labeled` or `relabeled`, and `relabels`
     grows by the group's size.
  4. On `Reconnect` or `Unavailable`: the pass ends (`Step::Ended`),
     nothing counted for this group or the tags not yet flushed.
  5. On any other error: retry each mail of the group with `set_tag`.
     Before each one, the row is read again (`label_target`) and the
     guards of step 1 applied again, with its current provider id: the
     retry can last minutes. A row the guards now skip counts nothing.
     `Ok` counts `labeled` or `relabeled`; `Reconnect` or `Unavailable`
     ends the pass; any other error counts `label_failed`. The stop
     signal is read before each mail of the retry: a stop ends the walk
     `Cut`, the mails already written stay counted.

  The stop signal is also read before each group call (step 2): a stop
  ends the walk `Cut`, the group left in the buffer.
- **When to flush.** When a tag's buffer reaches 1,000 rows (the Gmail
  limit, so one call per flush and tag), at the cap (above), and at
  every end of the walk that is not `Cut` or `Ended`: `Done`, and every
  `Step::Stop` (the cap, the `INDEX_PER_CYCLE` limit of classifier
  calls, a deferring classifier). Not at the end of each page: a page
  with a few writes per tag would cost one call per tag and page (50
  units each), more than single writes on a sparse mailbox (see
  Bounds).
- **A flush that ends the pass.** When the flush at the end of the walk
  meets `Reconnect` or `Unavailable`, the walk returns
  `LabelOutcome::Ended` with the counters so far, instead of `Done` or
  `Continue`, and the end of the pass goes on as for any `Ended`
  (checkpoint stored, stall bookkeeping unchanged). The tags flushed
  before the error stay written and counted.
- **Cursor.** The stored cursor never passes a buffered row. Every
  checkpoint the walk stores (after a classifier call, after a full
  page, at the end of a pass not `Done`) uses the settled cursor: the
  row before the earliest row still in any tag's buffer, or `after`
  when the buffers are empty. On `Cut` and `Ended`, the buffers are
  dropped without writing and the stored cursor is the settled one; the
  next pass walks those rows again.
- Walking rows again is safe: the next pass lists the labels again, so a
  row written before the end reads as tagged (`LabelStep::Nothing`); a
  row classified in the meantime has its category stored and is not
  sent to Claude again. The cost: one early buffered row of a rare tag
  pins the settled cursor, so a pass killed or stopped late walks again
  from that row. The walk again reads local SQLite only, no provider
  call beyond the listing every pass already makes.
- **Replay after a rewind.** Every checkpoint also stores `walked`, the
  last row the walk passed (`after`), when the settled cursor is behind
  it, and clears it otherwise. The next pass reads it with the cursor.
  A row with an id up to `walked` is replayed: it was already handled
  and counted by an earlier pass, except for its relabel, which may
  have been dropped with the buffer.
  - `LabelStep::Relabel` and `Replace` act as usual: buffered, written
    at flush, counted `labeled` / `relabeled` / `label_failed`. A row
    already written reads as tagged and is `Nothing`.
  - Every other step changes and counts nothing: `Unclassified` is not
    counted, `Adopt` and `Classify` are skipped (the earlier pass
    adopted, classified, or counted the row).
  - A replayed relabel that `Mode::applies` refuses counts `simulated`,
    like any other row: within one pass the mode and the origin are
    fixed, so the earlier pass buffered it and counted nothing (the
    mode was switched to dry-run between the passes).
  - Once the stored cursor reaches `walked`, the field is cleared; it is
    cleared too when the run's label check ends or a new run starts,
    like the cursor.
  - Known limit: a replayed row whose write failed in a tag flushed
    before the rewind was counted `label_failed` then, and is counted
    again if it fails again. Fixed by `2026-12-18-label-counters-design.md`
    (#158).
- The `touched_since` guard keeps the pass's `listed_at` as its bound,
  however long a row stayed in the buffer.
- The `classify` path keeps calling `label()` and `set_tag` for its one
  mail, unchanged, outside the buffer and the cap.

### `domain`, `ports`, `sqlite`: the walked mark

- The run state carrying `label_after` (`domain/src/resync.rs`) gains
  `label_walked: Option<MailId>`, and `ports::LabelCheckpoint` gains the
  matching field, written like the other checkpoint fields (only when
  it changes).
- Migration `0019_label_walked.sql`:
  `ALTER TABLE resync ADD COLUMN label_walked INTEGER;` (no foreign key,
  like `label_after`). The sqlite adapter reads and writes it wherever
  it does `label_after`, and clears both together.
- The in-memory fake of the resync repository follows.

### Fakes and wrappers

- `FakeMailProvider` (`application/src/testing.rs`) implements
  `set_tag_many`: it records one call line,
  `set_tag_many <tag> <id>,<id>,...`, goes through `MailState::enter`
  (so `fail_on("set_tag_many", ...)` and `fail_next` work), checks every
  id exists (`NotFound` otherwise, before any change) and sets the tag
  on all of them.
- The wrappers forward the new method to the inner provider rather than
  using the default: `HookedProvider` (`sync/account.rs`) and `Gated`
  (`app/src/loops_e2e.rs`). `CountingProvider` (`app/src/sync.rs`) is a
  stub whose `set_tag` answers `NotFound`, not a wrapper: it keeps the
  default.

### Job counters and API

No change. The counters keep their names and meanings; only the cap's
value changes.

### Logs

The label check's end-of-pass log (`sync: labels checked`) is unchanged.
The Gmail adapter logs each `batchModify` chunk at debug level with its
size and tag key, never the ids.

## Bounds and quota

Gmail costs: `messages.list` and `messages.modify` 5 units each,
`messages.batchModify` 50 units. Per-user limit: 6,000 units a minute,
as measured in #132 (the label sync spec still uses the earlier 15,000).

With the buffer spanning pages, a pass makes at most one call per full
group of 1,000 and one call per tag for the remainders at its end. With
T tags (about ten in practice) and the cap of 5,000:

| Per pass, 100,000 labelled mails | Calls | Units |
|---|---|---|
| `tagged()` listing | ~200 | ~1,000 |
| Writes at the cap, full groups | 5 `batchModify` | 250 |
| Writes at the cap, worst case (one remainder per tag) | 5 + T | ~750 |
| Total | | ~1,750, about 30 % of a minute's budget |

Today: ~3,500 per pass for 500 writes.

- Worst case, 100,000 mails to rewrite: 20 passes instead of 200, about
  20 minutes at one pass a minute, about 35,000 units instead of
  700,000.
- Sparse case, a few mails to relabel spread over the whole index: one
  call per tag at the end of the pass, at most T × 50 units; single
  writes would cost 5 per mail.
- Failed group: the per-mail retry costs 5 units per mail of the group,
  at most 5,000 for a group of 1,000. Rare; Gmail answers 429 past the
  limit and the pass ends as `Unavailable` if retries fail.
- Known limit: Gmail ignores an id that no longer exists instead of
  failing the group, so that mail is counted as written. The sync marks
  it gone at its next listing; the counter is off by those mails for one
  pass. Observed on 2026-12-18; accepted, see
  `2026-12-18-label-counters-design.md`.

## Tests

Expected behavior comes from this spec and from today's tests of the
label check, which keep their cases.

- `gmail` (wiremock, invented ids, `tests/write.rs`):
  - `set_tag_many` sends one `batchModify` with `ids`, the added tag
    label and every other tag label removed, the lock kept;
  - the added label is created when missing, like `set_tag`;
  - empty ids: no request at all;
  - 1,001 ids: two calls, 1,000 then 1;
  - a bad id: `NotFound`, no request;
  - a 429 then 204: retried, `Ok`;
  - a 400 on the first chunk: error returned, the second chunk not sent;
  - a 401 twice: `Reconnect`.
- `ports`: the default `set_tag_many` loops over `set_tag` and stops at
  the first error (a minimal provider in the test).
- `application` (`label_check.rs`, `FakeMailProvider`):
  - several relabels of one tag make one `set_tag_many` call, not
    `set_tag` calls; two tags make two calls;
  - the buffer spans pages: rows needing writes on two pages give one
    call per tag;
  - a tag reaching 1,000 buffered rows is flushed before the walk ends;
  - each guard is applied at flush time: a row whose category changes,
    that is marked gone, pending, moved to trash or touched after it
    was buffered is not written and counts nothing;
  - group fails with `Failed` or `Rejected`: per-mail retry, the failing
    mail counts `label_failed`, the others `labeled` / `relabeled`;
  - group fails with `Unavailable` or `Reconnect`: the pass ends, the
    stored cursor is before the first buffered row, the next pass
    writes those rows;
  - per-mail retry hits `Unavailable`: the pass ends;
  - the cap: 5,001 rows to relabel write 5,000 and resume at the next
    row; failures in a group free room for more rows;
  - a stop (`Cut`) with a non-empty buffer writes nothing and stores the
    settled cursor;
  - a pass that reaches `INDEX_PER_CYCLE` classifier calls, or whose
    classifier defers, flushes its buffer before it returns `Continue`;
  - the flush at the end of the walk meets `Unavailable` on its second
    tag: the first tag stays written and counted, the outcome is
    `Ended`, the stored cursor is before the second tag's earliest row;
  - a stop during the per-mail retry ends the walk `Cut`, the mails
    already written counted;
  - a row changed between the group failure and its per-mail retry is
    not written and counts nothing;
  - a stop raised before a group call ends the walk `Cut` with no call;
  - replay: after a pass ended with rows buffered and unclassified rows
    behind them, the next pass writes the buffered rows and the job's
    `unclassified` counts each mail once; a replayed relabel refused by
    a mode switched to dry-run between the passes counts `simulated`
    once; a replayed row is not adopted or sent to Claude again; the
    stored `walked` is cleared once the cursor reaches it;
  - `sqlite`: the migration adds the column, a checkpoint writes and
    reads `label_walked`, and a new run clears it;
  - a checkpoint after a classifier call, with rows buffered before it,
    stores the settled cursor;
  - dry-run: rows are counted `simulated`, nothing buffered, no call;
  - the `classify` path still calls `set_tag` once, right after the
    classification.
- Existing tests of the cap (`RELABEL_PER_PASS`) and the helper
  `set_tags(&f)` count written mails across `set_tag` and `set_tag_many`
  lines.

## Documentation

- `README.md`: the label check paragraph (cap of 500 becomes 5,000,
  writes grouped per tag) and the resync paragraph on `sync_labels`
  (cap).
- `README.md`: the paragraph on how the check walks the mails once per
  run and resumes (rewind to the settled cursor, replay without
  counting twice).
- Doc comments: `RELABEL_PER_PASS` and the label check's module and walk
  docs (buffer, settled cursor, replay), `MailProvider::set_tag_many`,
  `LabelCheckpoint`.
- `server/crates/adapters/sqlite/README.md`: the new column, as the
  other migrations are listed.
- API: the description of `POST /api/v1/sync/resync` (cap 5,000).
- The default `set_tag_many` is tested in `application`
  (`testing.rs`), not `ports`: `ports` has no async test runtime.

## Left to other issues

- #156: several live labels per mail, and the listing cut at 100,000.
- Outlook (#27) and IMAP (#28) overrides of `set_tag_many`.

## Left to the builder

- Where the per-tag buffer and the settled cursor live in `Run`, and how
  the stored-checkpoint call sites read the settled cursor.
- Whether the re-read at flush loops over `label_target` or adds a
  multi-id read to the repository; the loop is enough (local SQLite).
- The order in which tags are flushed (any stable order, for
  deterministic tests).
