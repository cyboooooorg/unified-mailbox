# Lock mirror: the mailbox and the server agree on locks

Issue: #112 (phase #3, roadmap #60). Related: #18 (sync loop, spec
`2026-12-09-sync-loop-design.md`), #41 (lock a mail, `LockPush`), #23
(dry-run, `ActionOrigin::LockMirror`), #26 (audit), #16 (Gmail adapter,
`locked_ids`, the 100,000-id cap), #22 (`ProcessMail`, `locked_remote`
at insertion), #111 (full resync, `tagged` cap), #29 (reconciliation,
`message_key`), #44 (rules), #33 (label sync).

## Intent

A lock set in the webmail is never seen by the server, and a lock set
on the server (#41) never reaches the mailbox: the two diverge
silently. The columns exist (`mails.locked`, `mails.locked_remote`,
`0001_initial.sql:56-58`), `MailProvider::locked_ids` and
`set_locked` exist, nothing reconciles them. This step adds the
mirror: at the end of every account pass, the server reads the
mailbox's locks and, using `locked_remote` (the last value both sides
agreed on), lets the side that changed win.

The lock protects a mail from every automatic action (rules, purge,
bulk archive). A webmail lock the server does not know is a lock that
does not protect.

There is no client screen in this step (#77 comes first).

## Goals

- The lock rule of Mailbot (`app/worker.py:1177-1216`), run on every
  sync cycle, for every account, over the whole database.
- A lock changed in the webmail lands in `mails.locked`, audited with
  the `mailbox` actor.
- A lock changed on the server reaches the mailbox (active mode).
- Dry-run skips the mailbox write (`LockMirror`), and the divergence
  is pushed once the mode is active.
- A cut `locked_ids` listing (Gmail's 100,000-id cap) never unlocks
  anything.
- A failure shows in `accounts.last_error`.

## Non-goals

- The lock route and the immediate push (`push_locks`, `LockPush`):
  #41.
- Re-reading locks right before a rule run (Mailbot `W:1492`): #44.
- The lock pass of the manual label sync (`W:1152`): #33.
- Matching by `message_key` (Outlook ids change on move, IMAP): with
  the Outlook and IMAP adapters and #29. Gmail ids are stable.
- The `tagged` cap of #111.
- Any client screen.

## Anti-goals

- A mail past the cap treated as unlocked: no `locked = false` from
  the box, no unlock written to the box.
- A user lock (#41) written during a pass and overwritten by the
  mirror.
- A mailbox write of origin `LockMirror` in dry-run.
- A mirror that runs beside the account pass instead of inside it
  (Mailbot's `sync_labels` used a throwaway lock, `W:1115`).

## Mailbot's behavior (reference)

From `legacy-reader`, Mailbot repository:

- `sync_locks(account, provider, api_lock, rows, write)`
  (`W:1177-1216`). Per row: `box = message_key in locked_ids() or
  provider_id in locked_ids()`, `ours = locked`, `last =
  locked_remote`.
  - `box == ours`, `last != box`: `locked_remote = box`. No audit, no
    counter.
  - `box != ours`, `last != box`: the box changed, it wins: `locked =
    locked_remote = box`, audited (actor `mailbox`, id the account,
    label "Boîte <email>", action `verrouillé` or `déverrouillé`,
    changes `locked`), counter `locks_to_db`.
  - `box != ours`, `last == box`: Mailbot changed it. Only when
    `write`: `set_locked(provider_id, ours)`, then `locked_remote =
    ours`, no audit, counter `locks_to_box`.
  - `locked_ids()` raises: log, `lock_failed += 1`, account skipped.
    `set_locked` raises: log, `lock_failed += 1`, next mail.
  - `write = false` skips the third branch only, silently; the first
    two still write the database.
- Callers: end of a full resync with no backlog (`W:438-444`, `write =
  not dry_run`, rows of the listed window, trash excluded); the manual
  label sync (`W:1152`, `write = True`, every non-trash mail, not
  serialized with the account sync); a rule run (`W:1492`) and the
  backfill (`backfill.py:293`), both `write = False`, both treating a
  failure as blocking. Never on an ordinary cycle.
- `process` stores `locked = locked_remote = mail.locked`
  (`W:560-561`).
- Gmail `locked_ids` reads at most 100,000 ids, cut silently.
- Test: `tests/test_audit_worker.py:247-260` (a box lock on an old
  mail gives one `mailbox` entry, `verrouillé`). Not covered: the push
  branch, `write = False`, both failures, the unlock direction, the
  `locked_remote` refresh, the cap.

## Approaches

- **A. Every cycle, at the end of the account pass (chosen).** One
  `locked_ids` call per account per cycle (one or two Gmail requests:
  the lock label is small), and a query over the few rows that can
  differ. A webmail lock protects the mail from the next cycle on.
- B. With the full resync only (#111), as Mailbot. Waits for #29
  (phase #4); a webmail lock can stay unseen for days, which is why
  Mailbot had to re-read locks before each rule and in the backfill.
- C. Before each action that needs it (rules, purge). Each caller
  re-implements the read, and the mailbox write still needs a home.

## Decisions

### Kept from Mailbot

- The three-branch rule with `locked_remote`.
- The `mailbox` actor for a lock taken from the box; no audit entry
  for a `locked_remote` refresh nor for a write to the box.
- `locked_remote = locked` at insertion (already done:
  `server/crates/adapters/sqlite/src/mails.rs:182-183`).
- Trash rows are left out.
- A `set_locked` failure does not stop the other mails.

### Changed from Mailbot

- Runs on every cycle, over the whole database, instead of at the end
  of a full resync over the listed window.
- Runs inside `SyncAccount`, so it is serialized with the account's
  pass.
- Database writes are compare-and-set on `(locked, locked_remote)`: a
  concurrent user lock (#41) wins over the mirror's stale read.
- The cap is guarded: `locked_ids` says whether its listing is
  complete; a mail absent from a cut listing is "unknown", not
  "unlocked".
- A failure is a `last_error` code (`locks_failed`), not only a log
  counter.
- Dry-run counts what it skipped in the pass log (`locks_simulated`)
  instead of skipping silently.
- Audit action codes `locked` and `unlocked` (Mailbot's French
  strings).

### Dropped (here)

- The rule-run and backfill callers (`write = False`): #44 and the
  backfill (#50) decide their own re-read.
- The label-sync caller: #33.
- `push_locks`: #41.

## Design

### `domain`

- `lock_step(box: Option<bool>, ours: bool, last: bool) -> LockStep`,
  pure. `box = None` means the mail is absent from a cut listing.

  | `box` | condition | `LockStep` |
  |---|---|---|
  | `None` | any | `Nothing` |
  | `Some(b)` | `b == ours`, `last == b` | `Nothing` |
  | `Some(b)` | `b == ours`, `last != b` | `Refresh(b)` |
  | `Some(b)` | `b != ours`, `last != b` | `TakeFromBox(b)` |
  | `Some(b)` | `b != ours`, `last == b` | `PushToBox(ours)` |

- `Actor::mailbox(AccountId, &EmailAddress)`: kind `Mailbox`, id the
  account id, label the account's address.
- `AuditAction::Locked` (`locked`), `AuditAction::Unlocked`
  (`unlocked`). #41 reuses them for the user's lock.
- `SyncError::LocksFailed` (`locks_failed`).

### `ports`

- `MailProvider::locked_ids() -> Result<LockedIds,
  MailProviderError>`, `LockedIds { ids: Vec<ProviderMailId>,
  complete: bool }`. The doc keeps "inbox, archive, spam and trash".
- `MailRepository` gains:
  - `lock_states(account, box_ids: &[ProviderMailId]) ->
    Vec<LockState>`: rows of the account, location not `trash`, where
    `locked = 1 OR locked_remote = 1 OR provider_id IN box_ids`
    (chunks of 500, as `known`). `LockState { id: MailId,
    provider_id, subject, locked, locked_remote }`.
  - `mirror_lock(id, expected: (bool, bool), locked: bool,
    locked_remote: bool, audit: Option<AuditEntry>) -> bool`: one
    `UPDATE … WHERE id = ? AND locked = ? AND locked_remote = ?`, the
    entry in the same transaction, written only when a row changed;
    returns whether it did.

### `gmail`

`ids_of_label` returns `(ids, complete)`; `locked_ids` returns
`LockedIds` with that flag (no lock label: empty, complete). The
`gmail_label_listing_cut` warning stays. `tagged` keeps its signature
(#111).

### `sqlite`: migration `0011_locks`

Rebuild of `audit` as in `0009` (create, copy, drop, rename, the four
indexes), the `action` list gaining `locked` and `unlocked`. The actor
list already holds `mailbox` (`0006`). `mails` is unchanged.

### `application`: `MirrorLocks`

Called by `SyncAccount::execute` after the folder loop, before
`finish`, with the open provider and the `Pass`, only when the pass
has no `end` and is not `cut`.

1. `mode = EffectiveMode`; `push = mode.applies(LockMirror)`.
2. `provider.locked_ids()`. `Reconnect` and `Unavailable` end the pass
   through `ended_by`, as any provider error of the pass. Any other
   error: warn `lock_listing_failed`, `locks_failed = true`, return.
   `complete == false`: warn `lock_listing_cut`.
3. `rows = mails.lock_states(account, &ids)`.
4. Per row, first `stop.stopped()`: when raised, return `Cut` and
   `SyncAccount` marks the pass `cut` (not recorded, as for a stop
   elsewhere). Then `box = ids.contains(provider_id) ? Some(true) : complete ?
   Some(false) : None`, then `lock_step`:
   - `Refresh(b)`: `mirror_lock(id, (ours, last), ours, b, None)`.
   - `TakeFromBox(b)`: `mirror_lock(id, (ours, last), b, b,
     Some(entry))`, entry `Locked` or `Unlocked`, actor
     `Actor::mailbox(account.id, &account.email)`, resource `mail`,
     `resource_id`, `resource_label` = subject, `account_id`, changes
     `locked: ours → b`. Counter `to_db`.
   - `PushToBox(v)`: `!push` → counter `simulated`, nothing written.
     Otherwise `set_locked(provider_id, v)`; `Ok` →
     `mirror_lock(id, (ours, last), ours, v, None)`, counter `to_box`;
     `Reconnect` or `Unavailable` → end the pass as above, stop;
     `NotFound` → the mail is gone from the mailbox: warn
     `lock_push_not_found`, no `locks_failed`, no write, next row (the
     prune, #32, deals with the row); other error → warn
     `lock_push_failed`, `locks_failed = true`, next row.
   - A `mirror_lock` that returns `false` (changed meanwhile) is left
     to the next cycle, no counter.
5. One info log per account when a counter is non-zero: `to_db`,
   `to_box`, `simulated`.

Known limits:

- A push uses the value read at the start of the mirror, so a user
  lock (#41) changed between the read and `set_locked` can briefly be
  overwritten in the mailbox. #41 must serialize its push with the
  account pass.
- A locked mail deleted for good in the mailbox reads as unlocked in a
  complete listing and gets an `unlocked` entry by the `mailbox` actor
  until it is marked gone. The reconciliation (#29, spec
  `2026-12-09-reconcile-design.md`) marks a mail gone only when it saw
  it: received in the incremental window (the last 2 days) and still
  stored in the inbox or junk. The mirror skips gone rows, so the limit
  now holds for the other mails: older ones, and ones archived, filed
  or trashed before being deleted for good. The full resync (spec
  `2026-12-10-full-resync-design.md`) marks those gone too, within
  `RESYNC_INTERVAL_HOURS`; the limit is closed by the prune work (#32, spec
  `2026-12-10-prune-gone-design.md`: a locked row is located before
  an unlock).

`finish` picks `locks_failed` after `mails_failed` and before
`classifier_paused`. `PassReport` carries a `locks_failed: bool`.

The rows are read once; a lock changed by the user between the read
and the write fails the compare-and-set and wins.

### `http`

- `AuditActionDto` gains `locked`, `unlocked`.
- The `last_error` doc (`server/crates/http/src/accounts.rs:78-92`)
  lists `locks_failed`.
- `api/openapi.json` regenerated, client types regenerated.

### Logs

Codes only, no mail id or address: `lock_listing_failed`,
`lock_listing_cut`, `lock_push_failed`, and the per-account counters.

## Tests

No network: `FakeMailProvider` (its `locked_ids` gains a settable
`complete` flag), `InMemoryMails` (the two new methods),
`FixedClock`.

- `domain`: `lock_step`, every row of the table, including the unlock
  from the box and `None`; `Actor::mailbox`; the new codes.
- `MirrorLocks` through `SyncAccount`:
  - box locks an unlocked mail → `locked`, `locked_remote` true, one
    `locked` entry by `mailbox` (Mailbot `test_audit_worker.py:256`);
  - box unlocks a locked mail → one `unlocked` entry;
  - box and base agree, `locked_remote` stale → refreshed, no entry,
    no provider write;
  - server changed (`locked` true, `locked_remote` false, box false)
    → `set_locked(id, true)`, `locked_remote` true, no entry; and the
    unlock direction;
  - dry-run → no `set_locked`, `locked_remote` unchanged; the same
    row is pushed on the next pass once active;
  - dry-run still takes the box's change into the database;
  - cut listing → a locked mail absent from it stays locked and gets
    no write; a listed one is still handled;
  - `locked_ids` `Failed` → no row touched, `last_error =
    locks_failed`; `Unavailable` → `provider_unavailable`;
    `Reconnect` → `MarkForReconnect`;
  - `set_locked` fails on one mail → the next mail is still pushed,
    `locks_failed`, the failed row's `locked_remote` unchanged;
  - compare-and-set lost (the row changed after the read) → nothing
    written, no entry;
  - a trash row is ignored;
  - a pass ended or cut → `locked_ids` not called;
  - code priority: `mails_failed` over `locks_failed` over
    `classifier_paused`.
- SQLite: `lock_states` over more than 500 box ids, trash excluded,
  rows with neither flag nor box id excluded; `mirror_lock` writes
  and audits in one transaction, and writes nothing when `expected`
  does not match; the migration keeps existing rows and accepts
  `locked`, `unlocked`.
- Gmail: `locked_ids` at the cap returns `complete: false`
  (`tests/read.rs:835`), under it `complete: true`; no lock label →
  empty, complete.
- HTTP: the audit DTO round trip of the new actions.

## Documentation

- README: the lock mirror in the sync section (every cycle, who wins,
  dry-run, cap), `locks_failed` in the account errors.
- Gmail adapter README: `locked_ids` completeness.
- Doc comments of `lock_step`, `LockedIds`, `MirrorLocks` and the new
  repository methods.

## Left to other issues

Comments, no new issue:

- #41: reuses `Locked`, `Unlocked`; a `LockPush` that fails in dry-run
  is caught up only once active.
- #44: re-read the box locks before a rule run, as Mailbot did.
- #29 and the Outlook and IMAP adapters: match by `message_key`.
- #111: the same completeness flag for `tagged`.

## Left to the builder

- Module names; whether `MirrorLocks` is a use case of its own or a
  step module of `sync`.
- Whether `ids` becomes a `HashSet` before the per-row loop.
- The exact log fields.
