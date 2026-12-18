# Label check counters

Issues #158 and #161: three counting limits of the label check left by
the batched label writes spec (`2026-12-17-label-batch-modify-design.md`,
#122) and the label listing limits spec
(`2026-12-17-label-listing-limits-design.md`, #156).

Branch `fix/label-counters`. Closes #158, closes #161.

## Intent

The resync job's counters should mean what their names say, so a
client (#130) can show them as they are:

- A replayed row whose label write failed before the rewind is counted
  `label_failed` again if it fails again, or `labeled` / `relabeled` if
  it succeeds, though the run already counted it (#158, first point).
- A mail Gmail's `batchModify` ignores is counted as written (#158,
  second point).
- `label_listing_cut` counts passes, not accounts: one account past the
  listing guard over N passes reports N (#161).

## Goals

- A label write failure is counted once per run, and the failed row is
  not written again by a replay, the same as without a rewind (a settled
  failure is not retried within the run).
- The `batchModify` limit is stated from Gmail's observed behavior, not
  as a hypothesis.
- `label_listing_cut` counts accounts whose tag listing was cut at least
  once during the job.

## Non-goals

- #160 (peak memory at the 1,000,000 id listing guard): it concerns the
  listing, not counting; it stays separate.
- Detecting ids `batchModify` ignores (see Approaches): accepted and
  documented.
- Retrying a failed write within the same run: unchanged, the next run
  retries it.
- No new route, DTO or SSE event. Counter names do not change; only
  their descriptions do.
- Outlook and IMAP: no provider yet (#27, #28).

## Anti-goals

- A failure undercounted: a row whose first write attempt happens on
  the replay (it stayed buffered when the pass ended) is still counted
  when it fails.
- A stored mark that disagrees with the stored cursor and walked mark
  after a crash: the failures are written in the same checkpoint.
- An unbounded mark: only the failures the next pass can replay are
  kept.
- Extra Gmail calls or quota to check a group's result.

## Mailbot's behavior (reference)

From `legacy-reader`, Mailbot at `~/Developer/Cyboooooorg/mailbot`:

- The resync's `label_missing` (`app/worker.py:991-1059`) counts
  `labeled`, `classified` and `label_failed`; a failed write is counted
  once, logged, and not retried within the pass (`:1052`). The next
  resync recomputes what is left and may count the same mail `labeled`
  then.
- Resync and relabel writes are one per mail (`provider.apply`).
  `batchModify` is used only to rename legacy labels
  (`app/providers/gmail.py:428-435`); its empty response is not read
  and ignored ids are not handled.
- A cut label listing is silent (`gmail.py:79-95`); nothing counts cut
  listings per pass or per account.
- No test asserts these counters.

Mailbot has no rewind and no listing guard: the double counts this spec
removes come from the rewrite.

## Observed Gmail behavior

Checked on 2026-12-18 on the test Gmail account (an invented test mail
and a well-formed id that does not exist; the label added for the test
was removed after):

| Call | Gmail's answer |
|---|---|
| `batchModify` with an existing id and the missing one | 204; the existing mail gets the label, the missing id is ignored |
| `batchModify` with the missing id alone | 204 |
| `messages/{id}/modify` on the missing id | 404 `notFound` |

A mail in the trash still exists: the limit concerns only a mail
deleted for good between the listing and the write.

## Approaches

Replayed failures (#158, first point):

1. **A persisted failure mark** (chosen). The run keeps the ids of the
   rows whose label write failed and that a later pass may replay, in
   the same checkpoint as the walked mark. A replayed row carrying the
   mark does nothing. Counts stay exact and the run treats a failed row
   the same with or without a rewind. Costs a migration.
2. Count nothing on a replayed row. No migration, but a row that stayed
   buffered (never attempted) and fails for the first time on the replay
   is never counted.
3. Accept and document (today's known limit). Contradicts the batched
   writes spec's own choice of exact counters at the cost of a
   migration.

Ids ignored by `batchModify` (#158, second point):

1. **Accept and document, with the observed behavior** (chosen). The
   gap is rare (a mail deleted for good between listing and write), for
   one pass, and no wrong action follows; the next sync marks the mail
   gone.
2. Read the labels again after each group: at least one more call per
   group on every pass, for that rare gap.

`label_listing_cut` (#161):

1. **Deduplicate per account in the job** (chosen). The job, in memory,
   already sums the counters of every pass; it keeps the accounts
   already counted as cut. No migration; the set lives and dies with
   the job.
2. A flag in `ResyncState`, cleared at `start` and `done`. Survives a
   restart, but nothing reads the counter outside the job: a migration
   for nothing.
3. Keep it per pass. The client would have to never show it as a
   number of accounts: a trap left open.

One branch for both issues: they share the counter descriptions
(`README.md`, `http`, `api/openapi.json`).

## Decisions

### Kept from Mailbot

- A failed label write is counted once and not retried within the run
  that failed it (Mailbot: within the pass); the next run retries it.
- Ids ignored by `batchModify` are not detected.

### Changed from Mailbot

- A cut label listing is counted, once per account and job (Mailbot:
  silent; the listing limits spec added a per-pass count).

### Dropped

- Nothing.

## Design

### `domain`

- `ResyncState` gains `label_failed: Vec<MailId>` (ascending, no
  duplicates): the rows of the run in progress whose label write failed
  and that the next pass may replay. Empty when no run is in progress.
- `LabelCheckpoint` gains `failed: Option<Vec<MailId>>`: `None` keeps
  the stored set, `Some(ids)` replaces it (`Some(vec![])` clears it).
  `is_empty` accounts for it.

### `ports`

- `ResyncRepository::label_checkpoint` stores `failed` in the same
  write as the other fields, under the same condition (a run in
  progress). Its doc says so.
- `get` returns it; `start` keeps it on a resumed run and clears it on a
  new one, like `label_walked`; `done` clears it.

### `sqlite`

- Migration `0020_label_failed.sql`: a table
  `resync_label_failed (account_id, mail_id)`, primary key on both,
  `account_id` referencing the account with `ON DELETE CASCADE`,
  `mail_id` without a foreign key (like `label_after` and
  `label_walked`).
- `label_checkpoint` replaces the account's rows in the same
  transaction as the update of `resync` when `failed` is `Some`, and
  only when that update touched a row (a run in progress).
- `start` (new run) and `done` delete the account's rows.

### `application`: the label check

- `Run` loads the stored set at start (`BTreeSet<MailId>` or
  equivalent) and adds a row when its write fails:
  - in `flush_tag`, the per-mail retry's other errors (today
    `label_failed += 1`);
  - in `label`, the single write after a classification.
  A `Reconnect` or `Unavailable` ending the pass marks nothing: the row
  stays buffered and is replayed, as today.
- At the walk, a replayed row (id up to the walked mark) carrying the
  mark is `LabelStep::Nothing`, whatever its step: it was counted when
  it failed.
- `save` writes the set when it changed since the last stored one,
  keeping only the ids after the cursor written and up to the walked
  mark written; when the walked mark is cleared (or there is none), the
  set is cleared too. Rows at or before the cursor are never walked
  again in the run, so they need no mark.
- The doc comment on `LabelCheck` drops the known limit and states the
  rule.

### Job counters and API

- `ResyncJob` gains the set of accounts already counted as cut.
  `follow_resync_jobs` counts a fresh report's `label_listing_cut` only
  for the first report of that account that has it; later ones count 0.
- `LabelCounts::label_listing_cut` stays per pass (a `bool`); only the
  job's sum changes meaning.
- Counter descriptions in `server/crates/http/src/sync.rs` and
  `jobs.rs`: `label_listing_cut` becomes "accounts whose label listing
  was cut at least once during the job"; `label_failed` gets a
  description in `jobs.rs`. `api/openapi.json` and the client's
  generated types are regenerated.

### Fakes

- The in-memory `ResyncRepository` fake (`application/src/testing.rs`)
  follows the port: stores, returns, keeps and clears the set like the
  SQLite one.

## Bounds

The mark holds at most the failures between the stored cursor and the
walked mark, a window bounded by the rows one pass walks (the 5,000
write cap and the classifier caps). No extra provider call.

## Tests

Expected behavior comes from #158, #161, the observed Gmail behavior
and the decisions above.

- `sqlite`: `label_checkpoint` stores, replaces and clears the set;
  nothing is written without a run in progress; `start` keeps it on a
  resumed run and clears it on a new one; `done` clears it; deleting
  the account deletes its rows; the migration test covers the table.
- `application` (label check):
  - a row whose retry fails in a group settled before a rewind (another
    tag still buffered, pass ending `Ended`) is counted `label_failed`
    once over both passes and is not written by the replay, whether the
    write would fail again or succeed;
  - the same for a write failing after a classification;
  - a retry ending `Unavailable` midway: the rows failed before it are
    not written or counted again by the replay; the rows not attempted
    are written and counted then;
  - a buffered row never attempted that fails on the replay is counted
    once;
  - the set is cleared once the cursor reaches the walked mark, and a
    `Done` pass leaves nothing stored;
  - the checkpoint after a failure carries it (a crash after that
    checkpoint does not recount).
- `application` (resync job): one account cut over two passes counts 1;
  two accounts cut count 2; a new job counts the same account again.
- `gmail`: no new test. `set_tag_many_sends_one_batch_modify` already
  pins `Ok` on Gmail's 204, and a mock cannot tell an existing id from
  a missing one; the observed behavior is stated in the docs.

## Documentation

- `README.md`: the counters paragraph (`label_listing_cut` per account,
  a failed write counted once per run), and the `batchModify` limit
  where failed writes are described.
- `server/crates/adapters/gmail/README.md`: the `batchModify` paragraph
  states the observed behavior.
- Doc comments: `LabelCheck`, `LabelCounts`, `ResyncState`,
  `LabelCheckpoint`, `ResyncRepository::label_checkpoint`,
  `MailProvider::set_tag_many`, Gmail's `set_tag_many`, `ResyncJob`.
- Specs: the batched writes spec's two "Known limit" paragraphs point to
  this spec; the listing limits spec's counter line notes the change.
- API: the counter descriptions, regenerated into `api/openapi.json`.

## Left to other issues

- #160: peak memory at the listing guard.

## Left to the builder

- The exact Rust type of the in-memory set and where `Run` keeps the
  last stored one.
- Whether `ResyncState::label_failed` is read by `get` or by a separate
  port method, as long as one checkpoint writes it with the walked mark.
- The fake's representation of the set.
