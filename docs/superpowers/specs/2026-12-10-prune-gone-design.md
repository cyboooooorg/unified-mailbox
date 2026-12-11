# Removing gone mails from the index

Issue #32, phase #4, roadmap #60. PR C of the full resync (spec
`2026-12-10-full-resync-design.md`, #111, #117). Builds on the
reconciliation (#29, spec `2026-12-09-reconcile-design.md`) and the lock
mirror (#112, spec `2026-12-09-lock-mirror-design.md`). Related: #124
(a full pass holds the cycle), #77 (client).

Branch `feat/prune-gone`. Closes #32.

## Intent

The full resync marks with `gone_since` every stored row the mailbox no
longer has, and reconciliation does the same for recent mails `locate`
cannot find. Nobody removes those rows: a mail deleted for good stays in
the index forever, in lists, search and counts. This change removes a
row once its absence is confirmed by a later complete inventory, behind
a breaker that stops everything when too many mails seem to vanish at
once, and leaves a per-account trace of what the last run did.

It also closes the lock mirror's last known gap: a locked mail deleted
for good reads as unlocked from its absence in the lock listing, and the
mirror writes an `unlocked` entry by the mailbox for a mail nobody
unlocked.

## Goals

- A row gone for at least 12 h and still absent from a complete
  inventory is removed from the index, with one audit entry.
- A suspicious inventory (more than 10 % of the mails outside trash and
  junk missing, and at least 20 of them) marks nothing gone and removes
  nothing.
- A user who really deleted that many mails can confirm it, and the
  prune goes on for the mails they accepted, never for more.
- Each account keeps the state of its last prune run, exposed in the
  account list, so the client can say "suspended" or "N removed".
- A locked mail deleted for good is marked gone, never reported as
  unlocked.

## Non-goals

- Any client screen (#77 first): the API exposes the state, the client
  shows it later.
- A notification when the breaker trips: backlog issue (filed with this
  branch).
- Moving the full pass out of the cycle (#124): the removal is SQL only,
  its cost does not change that issue.
- Outlook and IMAP inventories (#27, #28): the prune works on any
  provider whose `inventory` reports `present`.
- A list filter or count of gone mails for the client.

## Anti-goals

- Touching the mailbox. The prune removes index rows only; the
  invariant "no permanent deletion" is about mails in the mailbox and
  stays whole.
- Removing a row on the strength of an incomplete, cut, failed or empty
  inventory, or of a single absence.
- Removing a row the server changed after the inventory started, or one
  with a pending action.
- Reading the breaker's trip as an error of the account: the sync goes
  on, only the marking and the removal wait.

## Mailbot's behavior (reference)

From `legacy-reader` (Mailbot `app/worker.py` `W:`, `app/db.py` `D:`,
tests `tests/test_prune_gone.py`, `tests/test_audit_worker.py:247-273`):

- `prune_gone` (W:1702-1755) runs at the end of a finished history pass,
  about once a day per account; never when the pass is interrupted.
- It lists every id of the mailbox (`list_present`, 500,000, all
  folders, spam and trash included). An error or an incomplete listing
  writes `prune_note` ("Nettoyage non fait : …") and changes nothing.
- Missing: a row whose `provider_id` is not listed and whose
  `message_key` is not listed either (Outlook ids change on a move).
- Breaker (W:1726-1734): `kept` = rows outside trash and junk,
  `kept_missing` = missing rows among them, gone ones included on both
  sides; trips when `kept_missing > 0.10 × kept` (strict). Tripped:
  nothing marked, nothing cleared, nothing removed, a note with both
  numbers, a warning in the logs, no notification. Recomputed at each
  run.
- Otherwise: `gone_since` cleared on rows back, set on rows newly
  missing, and rows missing with `gone_since <= now − 12 h` deleted
  (`PRUNE_CONFIRM_DELAY`, a constant). The row goes with its FTS entry;
  one audit row each, action "retiré de l'index", resource key the
  `message_key`, label the subject, actor `Système · mails disparus`.
- Trash and junk rows are marked and removed like the others; they are
  only left out of the breaker (the provider empties them itself).
- `prune_note` (text, accounts table): removed and waiting counts, or
  why nothing was done; `pruned_total` cumulative. Shown with the
  history task status. A `reconciled` bus event when rows were removed.
- Tested: incomplete listing; moved mail matched by key; second pass
  under 12 h removes nothing; a mail back is cleared while another is
  removed after 13 h (FTS cleaned, total incremented); breaker trips;
  provider error; 40 trash rows missing are marked and removed without
  tripping, while the breaker still applies to the others; audit actor
  and action of the mark and of the removal.
- Untested: an empty listing, locked mails (no special treatment).

## Approaches

The open choices, as the user decided them (2026-12-10):

1. **Breaker scope.**
   - **Before any write (chosen).** A first read of the rows counts the
     missing ones; tripped, the inventory walk runs as if `present`
     were false: moves, read states and back rows are still written,
     nothing is marked gone, nothing removed. Mailbot's scope, and a
     wrong inventory cannot mark thousands of rows gone, which would
     take them out of the label check and the lock mirror. Costs one
     more read of the account's rows.
   - Removal only: simpler, but the mass marking stays possible.
2. **`prune_note`'s form.**
   - Job counters only: lost for the daily run, which has no job.
   - **Structured state per account, exposed in `AccountDto.prune`
     (chosen).** No text on the server; the client words it.
   - The same plus a notification on a trip: left to a backlog issue.
3. **A breaker that never lets go.** Missing rows are never removed
   while it trips, so they keep it tripped at every run: a small
   account (8 mails, 1 deleted) or a real clean-up of 15 % of a box
   would stay suspended for good.
   - Mailbot's breaker alone: no way out but the database.
   - A floor of 20 missing mails: small accounts fixed, a real
     clean-up still blocked.
   - **The floor plus a confirmation by the user (chosen).** Refined
     in the spec: the confirmation accepts the number of missing mails
     the suspended run saw, rather than lifting the breaker for one
     pass, which would need a second confirmation 12 h later for the
     removal.
4. **Audit action.**
   - **A new action `pruned` by a new system task `prune` (chosen).**
     Reusing `deleted` or `removed` would read as a deleted mail; a
     row leaving the index is not one.

## Decisions

### Kept from Mailbot

- 12 h confirmation delay, a constant.
- Missing judged by provider id, then by message key.
- Breaker: strict `>` 10 %, per account, over rows outside trash and
  junk, gone rows counted on both sides; recomputed at each run.
- Tripped: nothing marked, nothing removed, a warning, no
  notification.
- Trash and junk rows marked and removed like the others.
- One audit entry per removed row, no body; the FTS entry goes with
  the row.
- A cumulative total per account.

### Changed from Mailbot

- **Where it runs**: in the full resync's `Inventory` phase, after the
  walk (Mailbot: after the history task, off by default). Daily by
  default, `RESYNC_INTERVAL_HOURS`.
- **What starts the clock**: any writer of `gone_since` (reconciliation
  through `locate`, a previous inventory, the lock mirror); the removal
  needs a complete inventory where the row is still absent.
- **Tripped breaker keeps the other updates**: moves, read states and
  back rows are still written (Mailbot returned before them, but its
  history pass had already relocated rows).
- **Structured state, not a sentence**: `prune_note` becomes
  `PruneState` (status, numbers, time), worded by the client.
- **Guarded removal**: compare-and-set on `gone_since`, `touched_at` and
  the pending action (Mailbot deleted by id).
- **Floor and confirmation**: the breaker needs at least 20 missing
  mails, and a suspended account can be confirmed by the user
  (Mailbot: no floor, no way out).
- **Audit action `pruned`, actor `system` task `prune`** (Mailbot:
  "retiré de l'index", system actor "mails disparus").
- **No `back` audit, no `gone` audit**: unchanged from the reconcile
  spec (Mailbot audited "disparu" and "retrouvé"). The removal is the
  only audited step.
- **Dry-run**: the prune runs; it maintains the index and never acts on
  the mailbox (Mailbot had no dry-run case).
- **Lock mirror**: a locked row absent from a complete lock listing is
  located first (Mailbot had no lock mirror check).

### Dropped

- The `reconciled` bus event: the job's counters and the account's
  prune state replace it.
- The `gone_delay_hours` value sent to the client: the delay is
  documented in the API description.

## Design

### `domain`

- `PRUNE_DELAY: Duration = 12 h` and `PRUNE_MAX_SHARE` (10 %).
- `Stored.gone: bool` becomes `gone_since: Option<DateTime<Utc>>` (or
  `gone` stays and `gone_since` is added; the builder picks; the
  reconcile rules keep their meaning).
- `PRUNE_MIN_MISSING = 20`.
- `breaker(kept: u64, kept_missing: u64, accepted: Option<u64>) ->
  bool`: trips when `kept_missing * 10 > kept` (integer arithmetic,
  strict) and `kept_missing >= PRUNE_MIN_MISSING`, unless `accepted` is
  set and `kept_missing <= accepted`. `kept == 0` never trips.
- `accepted` is cleared (by the run that writes the state) when the
  breaker would not have tripped without it: the accepted mails are
  removed, or came back.
- `counts_for_breaker(location)`: every location but `Trash` and
  `Junk`.
- `inventory_step` gains a `now` and a `Prune` outcome: absent,
  `complete.present`, `gone_since <= now − PRUNE_DELAY` → `Prune`.
  Absent and gone more recently → `Nothing` (waiting). The other rules
  are unchanged.
- `PruneState { status: PruneStatus, at, missing, kept, removed,
  waiting, total }` with `PruneStatus { Done, Suspended, Skipped }`:
  - `Done`: complete inventory, breaker held; `removed` this run,
    `waiting` = rows absent and not removed (newly marked or not old
    enough);
  - `Suspended`: the breaker tripped; `missing` and `kept` say why;
  - `accepted`: the number of missing mails the user confirmed, or
    none;
  - `Skipped`: the inventory failed, came back empty over stored
    rows, or did not reach every mail (`present` false); nothing
    concluded. `locations` or `read` false do not skip the prune:
    absence only reads `present`;
  - `kept` and `missing` are always the breaker's two numbers: rows
    outside trash and junk, and those of them absent (gone rows
    included); `Skipped` has both at 0;
  - `removed`, `waiting`: every location, trash and junk included; 0
    unless `Done`;
  - `total`: cumulative over the account's life (kept across runs),
    incremented in the removal's own transaction, so a run cut after
    removing rows still counts them.
- `AuditAction::Pruned` (`pruned`), `SystemTask::Prune` (`prune`).

### `ports`

- `MailRepository::prune(id, expected_gone_since, reconcile_from,
  audit) -> bool`: deletes the row when it still has that
  `gone_since`, no pending action and `touched_at` before
  `reconcile_from`; in the same transaction, writes the audit entry and
  adds 1 to the account's `pruned_total` (the adapter owns both tables;
  the in-memory fake mirrors it).
- `MailRepository::mark_gone(id, at, expected_locked) -> bool` for the
  lock mirror: sets `gone_since` when it is null and the lock state is
  the one read.
- `ResyncRepository::pruned(account, state, clear_accepted)` writes the
  run's status, time and numbers, never the total, and clears
  `accepted` only when told (a confirmation made during the run is
  kept unless the run no longer needs it); `get` (or a separate read, the
  builder picks) returns the last `PruneState` with the total.
- `inventory_rows` already returns gone rows; it must carry
  `gone_since`.

### `sqlite`: migration `0015_prune`

- Rebuild `audit` (as 0011) with `pruned` added to the action list.
- `resync` gains `prune_status`, `prune_at`, `prune_missing`,
  `prune_kept`, `prune_removed`, `prune_waiting`, `prune_accepted`
  (nullable), `pruned_total` (`NOT NULL DEFAULT 0`). Columns, not JSON, for the CHECK on the
  status. `done` and `start` do not clear them.
- An index on `mails (account_id, gone_since)` is not needed: the walk
  pages by id.
- The removal is `DELETE ... WHERE id = ? AND gone_since = ? AND
  action_status IS NOT 'pending' AND (touched_at IS NULL OR touched_at
  < ?)`; the FTS trigger removes the search entry.

### `application`

#### Inventory (`InventoryReconcile`)

1. `provider.inventory(500_000)` as today; a failure, `present` false
   or an empty inventory → as today, plus `PruneState::Skipped`.
2. **Breaker count**: walk `inventory_rows` once, reading only; for
   each row counted by the breaker, `kept += 1`, and when it is missing
   (by id, then key) `kept_missing += 1`. A stop during the count →
   `Cut`, nothing written. The count uses the walk's own matching
   (one shared function: id, then key restricted to ids no stored row
   holds, each inventory entry used once, rows in id order), so the
   count and the walk agree on which rows are absent.
3. Tripped → warn `prune_suspended` (`kept`, `missing`), and the walk
   runs with `complete.present = false`; state `Suspended`.
4. Walk as today; `Prune` → `mails.prune` with an audit entry (actor
   system `prune`, resource `Mail`, id, label the subject, account,
   `details { gone_since }`), counted `pruned` when it returned true.
   Rows absent and not pruned (marked now, or not old enough) are
   counted `prune_waiting`. A cut walk still reports the counters of
   the rows it handled, as today.
5. Walk done (not cut, not ended) → `resync.pruned(account, state)`.
   A cut or an end writes no state: the next pass redoes the count.

The count and the walk read the rows in two passes; a row changed in
between is caught by the compare-and-set of the walk.

#### Lock mirror (`MirrorLocks`)

When `lock_step` gives `TakeFromBox(false)` and the row was absent from
a complete listing (`seen == Some(false)`):

- `provider.locate(id)`, at most 50 per pass (a constant); rows beyond
  wait for the next pass, untouched;
- `Ok(_)` → the unlock as today (entry `unlocked` by `mailbox`);
- `NotFound` → `mails.mark_gone`, no audit entry, counted, info log
  `lock_gone`;
- `Reconnect`, `Unavailable` → end the mirror as other provider calls
  do (`LockOutcome::Ended`);
- `Rejected`, `Failed` → the row is skipped, `failed = true`
  (`locks_failed`), warn `lock_locate_failed`.

`TakeFromBox(true)` and the other steps are unchanged. A row marked
gone leaves the mirror: `lock_states` already excludes `gone_since`
rows, so it is located once, then waits for the prune.

#### Confirming a suspended prune (`RequestResync`)

`RequestResync` gains `confirm_prune: bool`. With it, for each
connected account whose last state is `Suspended`: `prune_accepted =
missing` of that state, one audit entry by the requesting device
(resource `Account`, action `Updated`, changes `prune_accepted` before
→ after), in one write (`ResyncRepository::accept_prune`). Then the
request goes on as today (every connected account, one shared job).
Accounts not suspended are untouched by the flag. A run that trips
again with more missing mails than accepted is `Suspended` with the new
numbers; the user can confirm again.

### Job counters

The `resync` job gains `pruned`, `prune_waiting` and `prune_suspended`
(0 or 1 per account, summed), in `ResyncCounts`, `count()`, the
`JobDto.counters` doc, `request_resync`'s doc and the README.

### `http`

`AccountDto.prune`: always present, `null` until the first run.

```json
{
  "status": "done",
  "at": "2026-12-10T03:00:00Z",
  "missing": 1,
  "kept": 12000,
  "removed": 2,
  "waiting": 1,
  "total": 41
}
```

`accepted` (nullable integer) is added to the object above.
`PruneStatusDto` `done | suspended | skipped`.

`POST /api/v1/sync/resync` takes an optional JSON body
`{ "confirm_prune": true }` (absent or `false`: today's behavior). The
doc says what it accepts and that the 12 h delay and the inventory
checks still apply. The doc says when each
happens, the 12 h delay and the 10 % threshold. `list_accounts` reads
the state through the resync repository (a read for the client may use
a query service); `set_account_history`, which also answers an
`AccountDto`, does the same. `api/openapi.json` and the client's generated code
are regenerated in the same commit.

### Logs

Info per account and run with non-zero `pruned` or `prune_waiting`;
warn `prune_suspended` with both numbers; info `lock_gone`; warn
`lock_locate_failed`. Never a mail id, subject or address.

## Bounds and quota

| What | Bound |
| --- | --- |
| Breaker count | one read of the account's rows per full pass |
| Removal | SQL only, no provider call |
| `locate` in the lock mirror | 50 per pass and account, 5 units each |

## Tests

No network: `FakeMailProvider`, `InMemoryMails`, `InMemoryResync`,
`FixedClock`. Mailbot's cases from `tests/test_prune_gone.py` and
`tests/test_audit_worker.py:247-273`, plus this spec's:

- `domain`: `breaker` at 10 % exactly (holds), just above (trips),
  `kept == 0`; trash and junk not counted; `inventory_step` `Prune` at
  exactly 12 h, `Nothing` at 11 h 59, `Prune` needs `present`.
- Inventory:
  - `present` false, failed, empty inventory → nothing marked or
    removed, state `Skipped`; `locations` false → the prune runs;
  - mail moved with a new id and the same key → not missing;
  - absent once → marked, `prune_waiting`, nothing removed; again
    under 12 h → nothing removed;
  - one back (cleared) and one absent 13 h → removed with its FTS
    entry, audit `pruned` by system `prune`, total incremented;
  - 19 missing out of 40 → no trip (floor); 20 out of 100 → trips;
    Mailbot's breaker case (10 of 40 missing) is a deliberate
    deviation: under the floor it no longer trips, and the ported test
    says so;
  - confirmed with 25 accepted → marked, then removed 12 h later
    without a second confirmation; `accepted` cleared once they are
    gone; 26 missing → trips again;
  - `confirm_prune` on an account not suspended → nothing accepted, no
    audit entry; on a suspended one → audit entry by the device;
  - over 10 % missing outside trash and junk → nothing marked, nothing
    removed, state `Suspended` with both numbers; moves and read states
    still written; a row back still cleared;
  - 40 trash rows missing, the rest intact → all marked, then removed,
    no trip; the breaker still applies to the others;
  - gone rows counted on both sides of the breaker;
  - a row touched after `reconcile_from`, or pending → not removed;
  - a stop during the count or the walk → no state written;
  - dry-run → removes the same way;
  - gone set by reconciliation (`locate`) earlier → removed by the
    inventory after 12 h.
- Lock mirror: absent locked row → `locate` → `NotFound` → gone, no
  `unlocked` entry; → found → unlocked as today; → `Failed` →
  skipped, `failed`; → `Unavailable` → `Ended`; over 50 → the rest
  untouched; an absence from a cut listing → no `locate`.
- Job: counters summed across accounts.
- SQLite: `prune` compare-and-set (each guard), FTS row gone, audit
  written in the same transaction; `pruned` state kept by `start` and
  `done`, total accumulated; migration 0015 keeps the audit rows and
  accepts `pruned`.
- HTTP: `AccountDto.prune` null, then each status; `request_resync`
  with and without a body.

## Documentation

- README: the prune (when a mail leaves the index, the 12 h delay, the
  breaker, the account's `prune` state, the counters); the lock mirror
  limit removed.
- `adapters/sqlite/README.md`: migration 0015.
- Full resync spec "Left to other issues" and lock mirror spec "Known
  limits": point to this spec.

## Left to other issues

- A notification when the breaker trips (new backlog issue).
- The client's display of `AccountDto.prune` (comment on the client
  issue, after #77).

## Left to the builder

- Whether `Stored` keeps `gone` beside `gone_since`.
- Module names and the exact log fields.
