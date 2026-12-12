# Saving the label check's progress during a pass

Issue #129 (roadmap #60, phase #4). Builds on the full resync (#111,
spec `2026-12-10-full-resync-design.md`, Full pass step 4), the
classifier stall (#128, `2026-12-11-resync-classifier-stall-design.md`)
and the label check outside the account lock (#140,
`2026-12-11-label-check-outside-lock-design.md`).

## Intent

The label check of a requested resync walks the window's rows by id and
keeps its cursor (`Run.after`) in memory. `SyncAccount::label_check`
(`server/crates/application/src/sync/account.rs`) stores it once, at the
end of the pass, with `label_progress`, after the stall
(`label_stalled`) and the abandon (`label_abandoned`). A pass that never
reaches that point loses its progress:

- a `RepositoryError` returned with `?` anywhere in the walk (a
  `label_rows`, `label_target` or `store_classification` failure);
- a process killed mid-pass;
- a resync round dropped after `STOP_GRACE` at shutdown: the stop
  signal is read only at the top of a page, so a page with classifier
  calls runs on past the grace.

The next pass restarts from the last stored cursor and asks Claude
again about every mail it rejected or gave up on in the lost pass, up
to `INDEX_PER_CYCLE` calls (default 200). A classified mail is not
asked again (its category is stored); a refused one is stored as
`Unknown` and is not asked again either. The cost is bounded but paid
in money, and a resync's whole point on a large backlog is to make
progress across many passes.

Two subtler losses come with it:

- **An abandon decided mid-walk and not stored.** Once the check gives
  up on the classifier, every later mail that needs it counts
  `unclassified` and the cursor moves past it. Today the abandon and
  the cursor are stored together at the end of the pass, so a lost pass
  loses both and the next one decides again. Any change that stores the
  cursor during the walk must never store it past that point without
  the abandon: otherwise the run ends `Done` with mails skipped, no
  `classification_abandoned` audit entry and no `label_abandoned`
  count.
- **A stall not cleared.** A pass that classifies mails clears
  `label_stalled_since` (progress resets the wait). If it is lost after
  storing its cursor but before clearing the stall, the next pass may
  give up on a classifier that was answering.

## Goals

- A pass that fails, is killed or is dropped mid-walk loses at most the
  row in flight, for every row that cost a classifier call.
- The cursor, the stall and the abandon are stored together, in one
  write, so none of them is ever ahead of the others.
- The cost stays negligible against the work it protects.

## Non-goals

- Storing the pass's counters (`LabelCounts`). They stay per pass, in
  memory, reported when the pass returns (see Decisions: counters).
- Reading the stop signal per row instead of per page (shutdown within
  `STOP_GRACE` during a page full of classifier calls). Left as an
  issue (see Issues). Done in
  `2026-12-12-label-check-stop-and-stall-design.md` (#147).
- Persisting the per-mail failure counts (`MailFailures`, three tries):
  they stay in memory.
- Any change to the check's rules, caps, steps, the API, the contract
  or the migrations.

## Anti-goals

- A cursor stored past a mail skipped because of an abandon that is not
  stored.
- A write per row walked: a window of tens of thousands of rows with
  nothing to do would make tens of thousands of writes for nothing.
- A second writer of the run state: the incremental pass still never
  touches the `resync` row.

## Mailbot's behavior (reference)

Mailbot's `label_missing` (`app/worker.py:991-1059`) kept no cursor.
Each full resync recomputed its to-do list from the database and the
mailbox labels; a restart dropped the resync, held only in memory, and
the user asked for it again. A refusal inside `label_missing` wrote
nothing, so the mail was asked (and billed) again at every resync.
Unified Mailbox already does better (a run-wide cursor, `Unknown`
stored on a refusal); this change only narrows what a lost pass costs.
No Mailbot test pins any of it.

## Approaches

- **A. Store the cursor after each page** (the issue's first idea).
  Cheap (one write per 1,000 rows), but it does not bound the loss in
  the case that matters: on a backlog the mails without a category
  follow each other, so a pass's 200 classifier calls usually fall in
  one page, and a page boundary saves nothing.
- **B. Store a checkpoint after each classifier call and at each page
  end, cursor, stall and abandon in one write** (chosen). At most
  `INDEX_PER_CYCLE` writes plus one per page per pass; one single-row
  `UPDATE` (under a millisecond) per call that takes seconds.
- **C. Store the cursor after every row.** Bounds the loss, but writes
  once per row walked, nearly all of them for rows that cost nothing.

The user picked B, and agreed that the label check now writes its own
run state.

## Decisions

- **What a checkpoint is.** `LabelCheckpoint { after: Option<MailId>,
  stalled_since: Option<Option<DateTime<Utc>>>, abandon:
  Option<LabelAbandon> }`, written by one new
  `ResyncRepository::label_checkpoint` in one statement. Each field
  says "keep what is stored" with an outer `None`:
  - `after: None` keeps the stored cursor;
  - `stalled_since: None` keeps the stored stall, `Some(x)` sets it to
    `x` (`Some(None)` clears it). The check sends `Some` only when the
    stall it computed differs from the one it read at the start of the
    pass, as `SyncAccount::label_check` does today. The reason:
    `SetSyncPaused` clears every stall (`clear_label_stalls`) when the
    user lifts the pause, and that can happen while a check walks (a
    round under way, or one a requested resync starts while paused).
    Writing back the value read at the start would undo that clear and
    let the next blocked pass give up at once (my call, after the
    builder check);
  - the abandon is written only when none is stored (an abandon, once
    stored, is never replaced or cleared before `done`, as today).
- **When the check stores one.** During the walk, after a row handled
  (`Step::Next`) whose handling made a classifier call (`classifications`
  went up: classified, refused, truncated, rejected or given up on),
  and after the last row of every page; at the end of the pass, for
  every outcome but `Done`; and when a classifier paused at the start
  skips the pass (its stall only). A checkpoint equal to what is
  already stored is not written.
  - Label writes (`set_tag`) get no checkpoint of their own: a row
    relabelled in a lost pass shows its label in the next pass's fresh
    `tagged` listing and costs nothing again. Adoptions are compare-and-
    set database writes that a redo finds done.
  - A row stopped on (`Step::Stop`) or ended on (`Step::Ended`) is not
    passed: the cursor stays on the last row handled, as today.
- **The stall in a mid-walk checkpoint.** When the check classifies and
  has no abandon: `None` once this pass classified a mail (both ends of
  the pass then leave it at `None` or `now`, and `now` is written by the
  end-of-pass checkpoint), else the stored value. Otherwise the stored
  value. The end-of-pass checkpoint writes the stall `finish` settles,
  as today.
- **The abandon in a checkpoint.** The run's abandon once taken
  (`stall.abandon`); one decided at the start but not yet taken
  (`pending`, before the first mail that needs the classifier) is not
  written, since no mail was skipped for it yet. Every mail skipped
  because of an abandon is behind a checkpoint that carries it.
- **Single writer.** The label check becomes the only writer of
  `label_after` and `label_abandon_*` during a run, and the only one
  that sets `label_stalled_since` (`clear_label_stalls`, from
  `SetSyncPaused`, still clears it, and a checkpoint that does not
  change the stall leaves that clear alone); `SyncAccount::label_check`
  no longer writes them and keeps only
  `done` (with its audit entry). This deviates from the stall spec's
  "the label check itself writes nothing to the run state": the
  checkpoint has to be written where the walk is. The resync loop still
  runs one label check per account at a time; no lock, no
  compare-and-set on the cursor.
- **The three old writes go.** `label_progress`, `label_stalled` and
  `label_abandoned` leave the port, the SQLite store and the in-memory
  fake: `label_checkpoint` replaces them (their tests are rewritten on
  it). `clear_label_stalls` stays (`SetSyncPaused`).
- **Counters.** `LabelCounts` stay per pass and reach the job only when
  the pass returns. A pass that fails already loses its counts (the job
  marks the account failed); with checkpoints, the rows it handled
  before its last checkpoint are no longer walked again, so they are
  not counted again either: the run's totals undercount instead of
  counting some rows twice. "Each mail is handled, and counted, once
  per run" becomes "handled once per run; counted once, unless its pass
  failed". Accepted: storing counters per run is out of scope.
- **A checkpoint that fails** returns its `RepositoryError` and fails
  the pass, as any other write of the walk; the previous checkpoint
  stands.

## Design

### `ports`: `ResyncRepository`

- Add `LabelCheckpoint` (in `ports` or `domain`, next to `LabelAbandon`:
  builder's call, following where `LabelStall` lives).
- Add `label_checkpoint(&self, account: AccountId, checkpoint:
  &LabelCheckpoint) -> Result<(), RepositoryError>`: writes only while a
  run is started (`started_at` set), like the methods it replaces.
- Remove `label_progress`, `label_stalled`, `label_abandoned`.

### `sqlite`

One `UPDATE resync SET label_after = COALESCE(?, label_after),
label_stalled_since = CASE WHEN ? THEN ? ELSE label_stalled_since END
(the flag true when the stall is to be set), label_abandon_cause = COALESCE(label_abandon_cause,
?), label_abandon_detail = CASE WHEN label_abandon_cause IS NULL THEN ?
ELSE label_abandon_detail END WHERE account_id = ? AND started_at IS NOT
NULL`. No migration.

### `application`

- `testing.rs`: `InMemoryResync::label_checkpoint` with the same rules,
  a count of the checkpoints written (for the cost test) and a way to
  fail the next one.
- `LabelCheck` / `Run` (`sync/label_check.rs`): `Run` keeps the
  checkpoint last stored (from the run state it is given) and a `save`
  that writes the current one when it differs. `walk` calls it as
  described in Decisions; `finish` calls it after settling the stall,
  unless the outcome is `Done`; `execute` calls it on the paused-start
  return. The doc comments of `LabelCheck`, `execute` and `walk` say
  the check stores its progress.
- `SyncAccount::label_check` (`sync/account.rs`): drops the
  `label_stalled`, `label_abandoned` and `label_progress` writes; keeps
  the outcome mapping, `end_with`, the counters, `done` and its audit
  entry, the warn and the info log.

### Unchanged

Rules, caps, steps and counters of the check; `LabelOutcome`; the
resync loop; the incremental pass; the API, `api/openapi.json`; the
schema.

## Tests

Expected behavior comes from this spec and the issue; Mailbot has none
to port.

- **Resume after a failure mid-page**: a pass whose storage fails after
  some classifier calls (for example on `store_classification` of a
  later mail) returns the error; the stored cursor is the last row with
  a classifier call before it; the next pass resumes after it and does
  not ask the classifier again about a mail rejected before the
  failure.
- **Page end**: a pass of only adoptions or nothing to do across more
  than one page, failing in the second page, keeps the cursor at the
  last row of the first page.
- **Abandon with the cursor**: a check that gives up mid-walk, skips
  mails, then fails before the end of the page: the stored state holds
  either neither (cursor before the abandoning mail) or both (abandon
  stored with any cursor past it); the next pass reaching the end ends
  `Done` with the `classification_abandoned` audit entry.
- **Stall cleared with progress**: a stall set long ago, a pass that
  classifies then fails: the stored stall is `None`; the next pass,
  with the classifier paused at its start, does not give up.
- **Paused at the start**: the check itself stores the stall, cursor
  kept.
- **A cleared stall survives**: a stall stored, a pass that classifies
  nothing, `clear_label_stalls` called mid-walk (from a provider hook):
  the next checkpoint and the end of the pass leave the stall cleared.
- **Cost**: a window with nothing to classify in one page ends `Done`
  with no checkpoint written; a pass with `n` classifier calls over `p`
  pages writes at most `n + p + 1`.
- **A failing checkpoint** fails the pass and keeps the previous one.
- **Existing tests**: those pinning the end-of-pass cursor, the stall
  and the abandon stay green (rewritten on `label_checkpoint` where
  they set state up).
- **SQLite and the fake**: `label_checkpoint` writes the three fields
  while a run is started and nothing otherwise; never replaces a stored
  abandon; `None` keeps the stored cursor and the stored stall,
  `Some(None)` clears the stall; a fresh `start` and `done`
  still clear them.

## Documentation

- `README.md`, Sync, the label check paragraph: the check remembers the
  last mail handled after each mail it asked Claude about, so a crash
  or a storage error costs at most the mail in flight.
- `server/crates/adapters/sqlite/README.md`, Resync state: the cursor
  and stall columns, written together by `label_checkpoint`.
- `2026-12-10-full-resync-design.md` (Full pass step 4, `ports`) and
  `2026-12-11-resync-classifier-stall-design.md` (the full pass, the
  port): a line pointing to this spec where they describe the
  end-of-pass writes.

## Issues

- File: read the stop signal before each classifier call, not only at
  the top of a page, so a shutdown during a page of classifier calls
  ends within `STOP_GRACE` (phase #4).
- PR: `Closes #129`.

## Left to the builder

- Where `LabelCheckpoint` lives, and its field names.
- How the tests inject a storage failure mid-pass (a hook on
  `InMemoryMails` or on `InMemoryResync`).
- Whether `save` compares with the stored checkpoint or tracks a dirty
  flag, as long as an unchanged checkpoint is not written.
