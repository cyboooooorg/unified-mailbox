# Label check: stop within the grace, and no stale abandon after a pause lift

Issues #147 and #146 (roadmap #60, phase #4). Both follow #129 (PR
#148, spec `2026-12-11-label-check-checkpoint-design.md`): the label
check stores its own checkpoint (cursor, stall and abandon in one
`label_checkpoint` write) after each classifier call and each full
page, and writes the stall only when it changed. They also build on
the classifier stall (#128, `2026-12-11-resync-classifier-stall-design.md`,
`give_up` and `SetSyncPaused`).

## Intent

**#147.** `Run::walk` (`server/crates/application/src/sync/label_check.rs`)
reads the stop signal only at the top of each page of `PAGE = 1_000`
rows. Inside a page, it never reads the signal. A page can hold up to
`INDEX_PER_CYCLE` classifier calls (seconds each), up to 500 relabels
(one provider call each) and their fetches. A shutdown raised mid-page
runs on past `STOP_GRACE` (10 s, `server/crates/app/src/sync.rs`), and
`within_grace` then drops the round. Since #129 nothing is lost but the
row in flight, but the shutdown is late and logs `resync_cut`. The
README promises that mails in flight get up to 10 seconds; the check
should stop at the next mail, not at the next page.

**#146.** `give_up` decides a `Stalled` abandon from the stall the pass
read at its start (`LabelStall::since`). `SetSyncPaused` clears every
stored stall when the user lifts the sync pause
(`clear_label_stalls`), so that "the first round after a long pause
does not end a check that had just started waiting". A walk already
running keeps its in-memory copy and can still abandon the classifier
in the same pass, after the lift. This also holds for an abandon
decided at the start of the pass but taken later (`pending`, taken at
the first mail that needs the classifier). The README says "lifting
the pause restarts the wait"; in that case it does not.

The case is rare: a requested resync running while the sync is paused,
a classifier blocked for at least `LABEL_STALL_HOURS`, and the pause
lifted during the walk. The fix is small and confined to a rare path,
so it is fixed rather than closed.

## Goals

- A shutdown raised during a label check stops it before the next row,
  and before the next classifier call: the check itself ends within
  one row's work, the call in flight included.
- The pass stopped this way ends as `LabelOutcome::Cut` with the
  cursor on the last row handled and its checkpoint stored, as a cut at
  the top of a page does today.
- A `Stalled` abandon is never taken from a stall that is no longer
  stored: lifting the sync pause during a walk restarts the wait for
  that walk too.

## Non-goals

- Reading the stop signal during `Run::start` (the `tagged` label
  listing, before the walk). `within_grace` still bounds it, and it
  stores nothing.
- Cancelling a classifier call or a provider call in flight: it ends
  or is dropped by `within_grace`, as today; the checkpoint of #129
  covers it.
- Re-reading the stall for a `Permanent` abandon: it does not depend
  on the stall.
- Notifying a running walk when the pause is lifted (see Approaches).
- Any change to the API, the contract, the schema or the migrations.

## Anti-goals

- A write per row walked: the stop adds no checkpoint of its own.
- A storage read per row or per blocked mail: the stall is re-read only
  when a `Stalled` abandon is about to be taken.
- A row stopped on counted as handled (the cursor moved past a row
  whose work was not done).

## Mailbot's behavior (reference)

Mailbot has no equivalent of either (`legacy-reader`):

- `label_missing` (`app/worker.py:991-1059`) reads no stop flag. On
  shutdown, `lifespan` (`app/main.py:71-88`) cancels the worker task
  once, with no grace; the `CancelledError` comes up at the next
  `await`, and an in-flight Claude call (`asyncio.to_thread`) is
  abandoned. Nothing is stored but the classifications already written.
- Mailbot has no stalled state and no abandon. Its sync pause
  (`set_paused`, `app/worker.py:273-279`) is read only by the wait
  loop of `run()`, so lifting it does not touch a running pass and
  resets no Claude backoff or failure counter.

No Mailbot test pins any of it. The expected behavior comes from this
spec, the README and the two issues.

## Approaches

**#147, where to read the signal:**

- **A. At the top of each row only.** Covers relabels, adoptions,
  fetches and classifier calls between rows. A stop raised while a row
  waits for a sync slot or fetches its mail still pays one classifier
  call.
- **B. Before the classifier call only.** Saves that call but misses
  relabels: a page of 500 relabels still runs on.
- **C. Both: at the top of each row, and again just before the
  classifier call, after the fetch** (chosen). The second read costs
  nothing and spares a paid call when the stop comes during the slot
  wait or the fetch; at most one fetch is wasted.

**#146:**

- **A. Re-read the stored stall before taking a `Stalled` abandon**
  (chosen). One `resync.get` on a rare path, no new plumbing.
- **B. Signal the running walk when the pause is lifted** (a
  generation counter shared through `Deps`, bumped by
  `SetSyncPaused`). Same result, with new wiring in `Deps`, `app` and
  the fakes.
- **C. Close as not planned.** Defensible given how rare it is, but it
  leaves the README and the stall spec ("lifting the pause restarts the
  wait") wrong in that case, for a few lines.

The user picked C for #147 and A for #146.

## Decisions

### Stop (#147)

- `Run::walk` reads `stop.stopped()` at the top of each row, before
  `box_tag`, and returns `LabelOutcome::Cut(self.counts)`. The read at
  the top of the page stays: it spares a `label_rows` query after a
  stop.
- `Run::classify` reads it once more after the fetch and before
  `judge`. A stop there returns a new `Step::Cut`, which `walk` maps to
  `LabelOutcome::Cut`. The stop signal reaches `classify` as an
  argument through `step` (builder's call: an argument or a field of
  `Run`).
- A row stopped on is not passed: `self.after` keeps the last row
  handled, as for `Step::Stop` and `Step::Ended`. Nothing is counted
  for it; the fetched mail is dropped.
- The checkpoint written at the stop is the end-of-pass one `finish`
  already writes for every outcome but `Done`: cursor on the last row
  handled, stall settled, and an abandon taken and not yet stored. No
  new write. A cut is not a blocked stop: the stall is cleared after a
  mail classified, else left, as a cut at the top of a page today.
- An abandon taken on a row (a `pending` one moved into
  `stall.abandon` at the start of `classify`) makes that row
  `Step::Next`, passed before any stop read; a stop is then seen at the
  top of the next row, and the end-of-pass checkpoint stores the
  abandon with the cursor on that row: the anti-goal of #129 (never a
  cursor past a skipped mail without its abandon) holds.

### Stale stall (#146)

- When `give_up` returns a `Stalled` abandon, mid-walk (`classify`, on
  `Defer(Paused | Unavailable)`) or at the take of a `pending` one (the
  start of `classify`), the check first re-reads the stored stall
  (`deps.resync.get(account.id)`, its `label_stalled_since`) and calls
  `give_up` again with it.
  - Still at the bound: the abandon is taken as today.
  - No longer at the bound (cleared by `SetSyncPaused`, the only other
    writer): no abandon. The in-memory stall (`stall.since`) and the
    value the pass compares against (`read_since`) both take the re-read
    value, so `finish` restarts the wait from `now` on a blocked stop
    and `save` writes it.
  - Mid-walk: the mail is a blocked stop (`blocked = true`,
    `Step::Stop`), as below the bound today.
  - `pending`: the abandon is dropped and the mail goes on to the
    classifier as usual (slot, fetch, `judge`); a classifier still
    paused gives a blocked stop through the mid-walk path, which no
    longer gives up.
- The re-read is safe: `give_up` returns `Stalled` only when the pass
  classified nothing, so the pass never wrote the stall itself; the
  stored value is the one read at the start unless `clear_label_stalls`
  changed it.
- A `Permanent` abandon is not re-read.
- A re-read that fails returns its `RepositoryError` and fails the
  pass, as any other read of the walk. A run state that reads with no
  stall counts as cleared.
- The start of the pass (`LabelCheck::execute`) is not changed: the
  full pass reads the run state just before calling it.

## Tests

In `label_check.rs`, with the existing fixture (`HookedProvider`'s
`on_fetch`, `StopFlag`, `ScriptedClassifier`, `InMemoryResync`):

- **Stop before the classifier call:** the stop raised from `on_fetch`
  on the second mail to classify. The pass ends `Cut`; the classifier
  got one request; the stored cursor is the first mail's row; the
  second mail has no category. Fails if the read before `judge` is
  removed.
- **Stop at the top of a row:** the stop raised after the first
  classifier call (a `StopSignal` that turns true once the classifier
  has a request, as `StopOnAsked` in `resync_all.rs`), with several
  relabels and mails to classify after it in the same page. The pass
  ends `Cut`; no later row is relabelled or fetched; the cursor is the
  first mail's row. Fails if the per-row read is removed (only the
  top-of-page read would be left).
- **Stop between relabels:** a page of relabels only, the stop raised
  from a provider hook on the first label write: one label written, the
  cursor on that row.
- **The checkpoint at a stop carries a taken abandon:** a `pending`
  abandon taken on a row, the stop raised before the next row: the
  stored state holds the abandon with the cursor.
- **A lift mid-walk prevents a stalled abandon:** a stall stored at
  the bound, a classifier that answers `Unavailable`, and
  `clear_label_stalls` called from `on_fetch`: no abandon; the pass ends
  `Continue` as a blocked stop; the stored stall is `now`. Fails without
  the re-read.
- **A lift before a pending abandon is taken:** a stall at the bound,
  the classifier paused at the start (so `pending` is `Stalled`),
  `clear_label_stalls` called from the `tagged` hook (`after_tagged`):
  no abandon; the mail goes to the classifier, which defers; the pass
  ends `Continue` with the stall `now`.
- **The stall still at the bound is re-read and abandoned as before:**
  existing tests (`unavailable_mid_walk_at_the_bound_counts_the_rest`,
  `blocked_at_the_bound_walks_without_the_classifier`) stay green.
- **A failing re-read fails the pass** (a way to fail the next `get` on
  `InMemoryResync`, if none exists).
- Existing stop tests (`stop_cuts`, `resync_all.rs` stop tests) stay
  green.

## Documentation

- `README.md`, Sync, the stop paragraph ("The sync and the resync stop
  cleanly with the server"): the label check stops before its next
  mail, and before asking Claude about one it has fetched.
- `README.md`, the label check paragraph: lifting the pause restarts
  the wait also for a check under way.
- `2026-12-11-label-check-checkpoint-design.md` (Non-goals, the stop
  per row) and `2026-12-11-resync-classifier-stall-design.md` (the
  user's pause): a line pointing here.
- Doc comments of `walk`, `classify`, `give_up` and `Step`.

## Issues

- PR: `Closes #147`, `Closes #146`.

## Left to the builder

- Whether the stop reaches `classify` as an argument or a field.
- The shape of the re-read helper (for example a `Run` method that
  re-reads, refreshes `stall.since` and `read_since`, and returns the
  abandon to take, if any).
- How the tests raise the stop and the clear at the right moment, as
  long as each test fails when the code it covers is removed.
