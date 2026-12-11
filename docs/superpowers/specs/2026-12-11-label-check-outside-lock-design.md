# Running a resync's label check outside the account lock

Issue #140, phase #4, roadmap #60. Builds on the full resync (#111,
#117, spec `2026-12-10-full-resync-design.md`), the resync loop (#124,
PR #141, spec `2026-12-11-resync-outside-cycle-design.md`) and the
classifier stall bound (#128, PR #143, spec
`2026-12-11-resync-classifier-stall-design.md`).

## Intent

The resync loop runs an account's full pass while holding the account's
pass lock (`SyncRuntime::account`, `resync_all.rs`), and the sync cycle
skips an account whose lock is held (`SyncRuntime::try_account`,
`all.rs`). The lock covers the whole full pass, label check included.

A requested resync's label check classifies up to `INDEX_PER_CYCLE`
mails per pass (default 200), each one a fetch and a Claude call, and
writes up to 500 labels. On a large backlog of unclassified mails a pass
lasts tens of minutes, and it repeats every round until the backlog is
done. The account gets no incremental pass meanwhile: its new mail is
indexed late, for hours on a large backlog. The resync loop spec
accepted this ("Accepted as is"); this change removes it.

What does not block: while the classifier is paused or unavailable
(the stall of #128, up to `LABEL_STALL_HOURS`), the check stops before
listing the labels, or at the first deferred mail, so the lock is held
only for the pass's listing and indexing (seconds).

## Goals

- An account's incremental passes run during its own label check: new
  mail is indexed and handled at the normal poll interval whatever the
  size of the classification backlog.
- No write of the label check undoes, or is undone by, a concurrent
  incremental pass on the same mail.
- The label check's cursor, stall and abandon state keep a single
  writer.
- No change to the label check's rules, counters, caps, cursor
  semantics, the API, the persisted state or the migrations.

## Non-goals

- The inventory and the window listing of the full pass: they stay
  under the lock (minutes, once a day).
- Concurrency between the label check and the user's manual actions
  (move, mark read, manual reclassification through the API): they
  already run outside the lock today; the protections below happen to
  narrow that race too, nothing more is done for it.
- A fair lock or an interleaving between the two loops.
- The IMAP adapter (#28): it does not exist yet; see Constraints.

## Anti-goals

- An incremental pass and a full pass's locked part running at the same
  time on one account (both write the account's rows, cursors and pass
  record).
- A label written on a mail that moved to the trash, disappeared, or
  whose category changed since the check read it.
- A pass record (`record_sync`) written out of order: a full pass
  finishing after an incremental pass must not move `last_sync_at`
  backwards.
- Two label checks of one account at the same time.

## Mailbot's behavior (reference)

From `legacy-reader` on `app/worker.py`, `app/db.py`:

- The 90-day label check (`label_missing`, W:991-1059) ran inside the
  sync cycle, after the account's listing, so it was serialized with
  that account's sync. The bulk relabel (`reclassify`, W:1061-1113) ran
  as a task of its own, concurrently with the sync loop, with no lock
  between them.
- Concurrent writes were last-writer-wins on the row
  (`update_message`, no condition). Only the sync's reconcile protected
  itself: it skipped rows touched since its listing (`touched_since`,
  W:829, 846-848; `tests/test_stale_listings.py`). `reclassify` worked
  from a snapshot read at its start and wrote the provider label with
  the snapshot's id, with no re-read; a stale Outlook id failed and was
  counted `failed`.

This design keeps Mailbot's concurrency between the sync and a
relabelling, and adds what it lacked: conditional category writes
(already there), a re-read before each label write, and an id ceiling.

## Approaches

1. **Release the lock before the label check** (chosen). The full pass
   does its locked work (listing, reconcile, indexing, inventory, lock
   mirror, pass record), releases the lock, then runs the label check
   with the provider already open. Solves the problem for any backlog
   size; the cost is making the check's writes safe beside an
   incremental pass.
2. Smaller label-check passes under the lock. Rejected: the resync
   loop awaits the lock and comes back after `BACKLOG_DELAY` (2 s),
   while the sync cycle only tries it at each poll interval (60 s by
   default): the sync would almost never get it.
3. One incremental pass interleaved after each label-check page, run by
   the resync round. Rejected: couples the two loops (the resync round
   would run the sync's work) for the same result as 1.

The user chose 1, with the re-read before each label write and the id
ceiling.

## Decisions

- **Deliberate deviation from the resync loop spec** (Decisions, "The
  whole full pass moves", and "One lock per account ... held for the
  whole pass"): the lock now covers the full pass up to its pass
  record; the label check runs after it, without the lock. That spec
  gets a line pointing here.
- **Order of a full pass**: open, resume pending, start, listing,
  reconcile, indexing, inventory (phase `Inventory`), lock mirror,
  pass record (`finish`), then, released, the label check (phase
  `LabelCheck`, no indexing backlog, pass not ended nor cut). Today the
  label check runs before the lock mirror and the pass record; it moves
  after them. The lock mirror does not depend on the check (the check
  writes categories and labels, never lock columns).
- **The pass record stays under the lock**: `record_sync` writes
  `last_sync_at = COALESCE(listed_at, last_sync_at)`, unconditionally;
  written after the lock is released, it could move `last_sync_at`
  behind a newer incremental pass.
- **A provider error during the check** (`Reconnect`, `Unavailable`,
  which end the check today through `pass.end_with` and `finish`): the
  check ends as today (cursor stored, run kept). `Reconnect` marks the
  account for reconnection (`MarkForReconnect`, as `finish` does);
  `Unavailable` sets the account's `retry_at` (`ended_by`, as today).
  No `record_sync` is written for it: the pass record was written
  before the check. The account's status therefore does not show
  `provider_unavailable` for a failure that happened only during the
  check; the next incremental pass, which hits the same provider,
  records it.
- **Re-read before each label write** (call made with the user: both
  `Relabel` and the label write after `Classify`): right before
  `set_tag`, the check reads the row again and writes the label with
  the row's current `provider_id`. It skips the write (counted as
  below) when the row is gone (`gone_since` set or the row deleted), is
  in the trash, has an action pending (`action_status = 'pending'`), or
  no longer has the category the step is labelling (changed by
  `ProcessMail`, a rule, a manual action or another writer: that writer
  owns the label). Counting: a skipped write counts nothing new
  (neither `labeled` nor `label_failed`) and does not use the relabel
  cap; for `Classify`, the classification itself stays counted
  `classified`.
  A `Relabel` is also skipped when the re-read row was touched
  (`touched_at`, set only by `record_action`) at or after the time the
  check asked for its `tagged` listing: that writer labelled the mail
  after the listing, which cannot show it. This closes the window the
  ceiling leaves: an incremental pass inserts a mail as pending (below
  the ceiling), the check lists the labels, then `ProcessMail` labels
  the mail and records its action, and the page reads it with its
  category and no label in the listing. The label written after a
  `Classify` is not subject to this rule: the check stored that
  category itself (compare-and-set on `category IS NULL`).
  Before the fetch of a `Classify` step, the row is re-read too: gone,
  deleted, pending, in the trash, or already given a category by
  another writer (a Claude call would be paid for nothing), it is
  skipped (no fetch, no classifier call, nothing counted); otherwise it
  is fetched, and its failures keyed, with its current `provider_id`.
  Accepted windows: a mail moved by the user (reconciliation does not
  set `touched_at`) between the `tagged` listing and its page read can
  still get a redundant, idempotent `set_tag`, counted `labeled`; and a
  move between the re-read and `set_tag` cannot be closed without the
  lock (the write then fails on a stale id on providers whose ids
  change, counted `label_failed`).
- **An id ceiling per pass**: when the check starts its walk, it reads
  the largest mail id of the account and walks only rows with
  `id <= ceiling`. Rows inserted afterwards by a concurrent incremental
  pass are left to the next pass of the check, whose `tagged` listing
  is taken after their insertion (they were labelled by `ProcessMail`
  when inserted, and the next pass finds the label). Without it, the
  check would compare them with a `tagged` listing taken before their
  label existed, and write it again. The ceiling is read before
  `tagged`.
  The cursor is unchanged: a pass that reaches the ceiling with no
  rows left ends `Done` as when it reaches the last row today; rows
  above the ceiling inserted during the last pass of a run are not
  checked by that run (they were handled by `ProcessMail`).
- **The cursor, stall and abandon state keep their single writer**:
  only the label check writes `label_after`, `label_stalled_since` and
  `label_abandon_*`, and `done`; the incremental pass never touches the
  `resync` row. One label check per account at a time is guaranteed by
  the resync loop: one round at a time, one pass per account in a
  round, and the round awaits every pass (`join_all`) before the next.
  No second lock and no compare-and-set on the cursor. A test pins that
  the incremental pass leaves the `resync` row alone
  (`incremental_pass_leaves_the_label_check_state_alone`); one check
  per account at a time is structural (the resync loop runs one round
  at a time and the round awaits every pass) and no new test pins it.
- **The indexing backlog condition stays**: the check runs only when
  the locked part of the pass left no indexing backlog, as today.
- **Shutdown**: unchanged. A stop during the check cuts it (`Cut`,
  cursor stored); a round dropped after `STOP_GRACE` drops the check
  with it.

## Constraints

- During the check, two connections to the account are open at once:
  the full pass's provider and the incremental pass's. Gmail (REST, the
  only provider wired today) has no limit on this. The global
  `MAX_MAILS_IN_FLIGHT` slots (8) still bound fetches across both.
- A future IMAP adapter (#28, Proton Mail Bridge) must accept two
  sessions per account; the IMAP spec takes this constraint.
- The incremental pass's `ProcessMail` and the check share the
  classifier gate and the monthly budget, as two accounts already do.

## Design

### `application`

#### `SyncAccount`

- `execute` keeps its signature for the incremental pass. The full
  pass is split in two steps (names left to the builder):
  1. the locked part, which runs today's pass up to `finish` and, when
     the label check is due (phase `LabelCheck`, not ended, not cut, no
     backlog), returns the open provider and what the check needs
     (`FullRun` fields: `started_at`, `classify`, `label_after`) with
     the pass report;
  2. the label check, given that provider and that state, which runs
     `label_check` as today (stall and abandon storage, cursor, `done`,
     audit, warn, counters), then handles an `Ended` outcome as above.
- The `PassReport` of a full pass carries the label check's counts and
  `ResyncStatus` as today, computed once both steps ran (or once the
  first one ended the pass).

#### `ResyncAll`

- Per account: await the lock, check `stop`, read the state, run the
  locked part, **drop the guard**, then run the label check step when
  the locked part returned one. `follow_resync_jobs` and the round
  report are unchanged.

#### `LabelCheck`

- At the start of a walk that will run (after the paused-classifier
  early return): read the ceiling (`mails.last_id(account)`), then
  `tagged`, then pages through `label_rows(account, since, after,
  ceiling, PAGE)`.
- `label` (the one place that calls `set_tag`) takes the row id and
  the key, re-reads the row (`mails.label_target(id)`), applies the
  skip rules above, then calls `set_tag` with the fresh `provider_id`.
  The check notes the time just before its `tagged` call; a relabel
  passes it to `label` for the touched rule, the label after a
  classification does not.
- A `Classify` step re-reads the row before its fetch and fetches the
  fresh `provider_id`.

### `ports`: `MailRepository`

- `label_rows` gains `up_to: MailId` (`id <= up_to`).
- `last_id(account) -> Option<MailId>`: the largest id of the account's
  rows (`None`: no row, the check has nothing to walk).
- `label_target(id) -> Option<LabelTarget>`, with `LabelTarget {
  provider_id, location, category, gone: bool, pending: bool,
  touched_at }`: `None` when the row no longer exists.

### `sqlite`

- `label_rows`: `AND id <= ?`.
- `last_id`: `SELECT MAX(id) FROM mails WHERE account_id = ?`.
- `label_target`: one row by id, on the read pool.
- No migration.

### Unchanged

The domain, `SyncAll`, the loops in `app`, the HTTP routes,
`api/openapi.json`, the counters and their descriptions.

## Tests

No network, invented data, the existing fakes (`HookedProvider` to
hold a provider call, `FixedClock`).

- Lock released during the check: with the check held inside a
  classifier call (or a `set_tag`), `try_account` on the account gives
  its guard, and `SyncAll::execute` runs the account's incremental pass
  (its new mail indexed) while `ResyncAll::execute` is still pending.
  Fails if the guard is held across the check.
- Locked part unchanged: from inside the inventory, `try_account` is
  `None` (the existing isolation tests keep passing).
- Pass record order: the full pass's `record_sync` is written before
  the check starts (a check held in a provider call sees the account's
  `last_sync_at` already set by the pass).
- Single writer: a check that stalls on its classifier leaves the
  same resync state, compared whole (cursor, stall, abandon columns
  and the rest), whether or not an incremental pass ran during it.
- Re-read before a label write, each skip rule reached:
  - the row's `provider_id` changed after `label_rows` read it → the
    label is written with the new id;
  - moved to the trash, marked gone, deleted, pending, category changed
    → no `set_tag`, nothing counted, the relabel cap untouched; for a
    classified mail, `classified` still counted;
  - touched (`touched_at`) at or after the listing time → no `set_tag`
    for a relabel, nothing counted; touched before it → written; a
    mail the check classified is labelled whatever its `touched_at`;
  - unchanged row → written as today.
- Re-read before a classification: a `provider_id` changed after the
  page read → fetched with the new id; gone, deleted, pending, in the
  trash or categorised since → no fetch, no classifier call, nothing
  counted.
- Ceiling: a row inserted after the ceiling was read (from inside
  `tagged`) is not walked by that pass; the next pass walks it and
  finds its label (`Nothing`).
- Provider error during the check: `Reconnect` marks the account for
  reconnection and stores the cursor; `Unavailable` sets `retry_at`;
  no second `record_sync` in either case.
- SQLite: `label_rows` with `up_to`, `last_id` (empty account, other
  accounts' rows ignored), `label_target` (each field, `touched_at`
  after `record_action`, missing row).
- The existing label check, stall and resync tests keep passing,
  updated only where the order (lock mirror and pass record before the
  check) is observable.

## Documentation

- README, Sync section: the account's incremental passes go on during
  its resync's label check; only the listing, inventory and indexing
  of a full pass hold them.
- The resync loop spec: a line pointing here from its "Decisions".
- The full resync spec, step 4: one line on the ceiling and the
  re-read.
- Doc comments of `SyncRuntime` (what the lock covers), `SyncAccount`,
  `ResyncAll`, `LabelCheck`, and the new repository methods.

## Issues

- #140: closed by this change.
- #28 (IMAP): comment the two-sessions constraint.

## Left to the builder

- The names and shape of the two steps of the full pass, and how the
  open provider is handed from one to the other.
- Whether `last_id` and `label_target` are separate methods or one
  query helper, as long as the port stays narrow.
- Test names and fixtures.
