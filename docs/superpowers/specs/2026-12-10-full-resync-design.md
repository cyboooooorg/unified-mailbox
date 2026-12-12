# Full resync, mailbox inventory and the label check

Issues #111 (full resync and the 90-day label check) and #117 (mails
stored outside the inbox and junk), phase #4, roadmap #60. Builds on
the sync loop (#18, spec `2026-12-09-sync-loop-design.md`), the
reconciliation (#29, spec `2026-12-09-reconcile-design.md`) and the
lock mirror (#112, spec `2026-12-09-lock-mirror-design.md`). Prepares
#32 (prune). Related: #31 (history), #33 (label sync), #44 (rules),
#113 (push), #119 (unread listing), #27 (Outlook), #28 (IMAP).

Delivered in three pull requests:

- **A** `feat/full-resync`: trigger, persistence, job, full pass,
  mailbox inventory (port and Gmail). Closes #117, refs #111 and #32.
- **B** `feat/label-check`: the label check and the completeness flag
  of `tagged`. Closes #111, refs #33.
- **C** (#32, its own spec): removal of gone rows, breaker, and the lock
  mirror's check before an unlock read from absence. Closes #32.

## Intent

The incremental pass reconciles the last 2 days of the inbox and junk.
A mail older than that, or stored anywhere else (archive, a folder, the
trash), keeps the location and read state it had when the server last
saw it: archived in Gmail last week, it still shows in the inbox; moved
from a folder to another, or deleted for good from the trash, the index
never learns it. Mails left without a Mailbot label in the mailbox (old
mails indexed without Claude, labels removed by hand) are never
repaired.

The full resync runs once a day and on request. It relists the whole
index window as Mailbot's button did, then takes an inventory of the
whole mailbox (every id with its location and read state, from
label-filtered listings, without fetching a single mail), reconciles
every stored row with it, marks the rows the mailbox no longer has, and
checks the Mailbot labels of the window.

## Goals

- Every stored mail, wherever it is, gets its real location and read
  state at least once a day.
- A stored mail the mailbox no longer has gets `gone_since`, wherever
  it was stored (the marker #32 removes on).
- Mails of the window without a Mailbot label get it back, adopt the
  mailbox's, or are classified (on request only).
- A manual resync followed as a job, with Mailbot's counters.
- A resync requested during a running one is never lost, nor one due
  when the server restarts.
- The cost stays a few thousand Gmail quota units per account and day.

## Non-goals

- Removing gone rows, the 10 % breaker, `prune_note`: #32 (PR C, spec
  `2026-12-10-prune-gone-design.md`, which replaces `prune_note` with a
  structured state).
- The lock mirror reading a locked mail deleted for good as unlocked:
  #32 (PR C) locates such a row before writing the unlock (see "Left
  to other issues").
- Continuous change tracking (`history.list`, push): #113.
- Outlook and IMAP inventories: #27, #28 implement the port method.
- Indexing the history beyond `INDEX_DAYS`: #31.
- Any client screen (#77 first).
- Rules: none exist yet (#44); "no rule matches" is always true until
  then.

## Anti-goals

- Fetching mails one by one to learn their location.
- Concluding a location, a read state or an absence from an incomplete
  listing.
- A resync running beside the account's pass instead of as that pass.
- Claude asked by the automatic daily run.
- Moving a mail. The resync writes labels only (label check), never a
  location.
- Overwriting a server change made after the listings were read.

## Mailbot's behavior (reference)

From `legacy-reader` (Mailbot `app/worker.py`, `W:`; `app/main.py`,
`M:`; `app/providers/gmail.py`, `G:`; `app/config.py`, `C:`):

- One feature, the "Vérifier les 90 derniers jours" button:
  `POST /api/resync` (M:397-401) calls `request_resync` (W:286-291):
  resets `resync_stats` unless one is pending, sets the in-memory flag
  `full_resync`, publishes `resync running`, wakes the loop. Never
  scheduled, never automatic; lost on restart.
- `run` (W:339-359) passes `full` to `sync_all`; the flag is cleared
  when `full and not backlog`, so full cycles repeat while a backlog
  remains. A request made during a full cycle is lost (cleared after
  the cycle).
- Full pass (W:383-398): both folders over `max(index_days(f))`
  (`INDEX_DAYS` 90, `JUNK_DAYS` 30, C:47-50), limit 20,000, so a mail
  moved between them is seen; then `reconcile` (W:821-884), indexing
  (W:405-430), then `label_missing` and `sync_locks` only when the
  account has no backlog (W:438-444).
- Rows reconciled: `received_at >= oldest` plus every row stored in
  archive, folder, elsewhere or trash (`messages_since`, `app/db.py`
  1195-1201). A row stored outside inbox and junk is updated only when
  listed again; never declared gone.
- `label_missing` (W:991-1059), over the listed ids (inbox and junk of
  the window; trash rows excluded, `app/db.py:1244-1255`):
  - reads every `Mailbot/*` (and legacy `Claude/*`) label, up to
    100,000 ids each, all folders (G:137-146); a failure counts
    `label_failed` and ends the check;
  - box label, no category (or `inconnu`): category taken from the
    box, actor `mailbox`; an audit row only when a category changed
    (`tests/test_audit_worker.py:226-236`);
  - box label and a category: nothing, even when they differ (#33's
    label sync makes the database win);
  - no box label, category `inconnu`: skipped, never re-billed;
  - no box label, a category: label applied again unless dry-run,
    counted `labeled`;
  - no box label, no category, no rule matches: `classify_stored`
    (W:943-989): body fetched when not stored, classified (budget and
    pause apply), label applied unless dry-run or trash, never moved,
    counted `classified` or `label_failed`. Mail age ignored.
- `resync_stats`: new, moved, read, gone, labeled, classified,
  label_failed, locks_to_db, locks_to_box, lock_failed.
- Gmail errors: `num_retries=4`; no quota accounting, no batch call.
- Untested: `request_resync`, the full flag, the dry-run branch of
  `label_missing`.

## Approaches

1. **Full pass plus a label-filtered inventory (chosen).** The pass
   relists the window as Mailbot did, then lists ids per location
   label (`INBOX`, `SPAM`, `TRASH`, `SENT`, each user folder), the
   unread ids and every id. Each id's location follows from its labels
   without a `messages.get`. About 3,000 units for a 100,000-mail box.
2. **Mailbot's window only.** Cheap, but #117 stays: rows outside the
   inbox and junk are never reconciled.
3. **`messages.get` per stored row.** 5 units per mail: 500,000 units
   and over 30 minutes of the per-user rate for 100,000 mails.
4. **`history.list`.** 2 units a page, but the history id expires
   after about a week, a full inventory is needed then anyway, and it
   is push's business (#113).

The user chose 1, run daily and on request.

## Decisions

### Kept from Mailbot

- A full pass lists inbox and junk over the larger of their windows,
  limit 20,000, reconciles, indexes.
- The label check runs at the end of a full resync, only once the
  account has no indexing backlog, with `label_missing`'s rules; the
  mail is never moved.
- A category `Unknown` (refused by the model) is never sent again.
- A label read failure skips the check for the account, counted
  `label_failed`.
- The counters of `resync_stats`.
- A manual resync covers every account.

### Changed from Mailbot

- **Daily and manual** (Mailbot: manual only). `RESYNC_INTERVAL_HOURS`
  (default 24, `0` = manual only).
- **Persistent request and progress** (table `resync`): a request is
  never lost, neither by a restart nor during a running resync
  (fixes the bug noted in #111).
- **The inventory** reconciles every stored row, wherever it is, and
  sets `gone_since` on absence (Mailbot: rows outside inbox and junk
  only followed when listed again; deletion left to the history task).
- **Claude only on request**: the automatic run adopts and re-applies
  labels; mails without a category are classified only in a resync the
  user asked for. The first resync of an account would otherwise send
  every mail indexed without Claude (older than `BACKFILL_DAYS`) to the
  classifier, unasked.
- **Label check scope**: every stored row received in the window,
  wherever it is now, except trash and gone rows (Mailbot: rows still in
  inbox or junk). The inventory locates them.
- **Dry-run through `Mode::applies`**: `LabelCheck` and `Reclassify`
  label writes are skipped (dry-run spec table); the classification is
  still stored, as `ProcessMail` does in dry-run.
- **`tagged()` reports completeness**: a mail past a label's cap is
  never treated as unlabelled.
- **The job carries counters**: jobs gain a `counters` map.
- **No `locate` in a full pass**: the inventory answers the vanished
  candidates for free.
- **A re-applied label writes no audit entry**: the database does not
  change, the mailbox is brought back to it (counted `labeled`).
- **Only live tags count in the box** (B): a `Mailbot/<x>` label whose
  tag `x` no longer exists reads as no label, matched case-insensitively
  like `ProcessMail`'s adoption (Mailbot adopted the raw key, a category
  naming no tag). A row with a category gets its label back over it; a
  row without one is classified on request.
- **A refusal stores `Unknown`** (B), as `ProcessMail` does, so the
  check never bills the mail again (Mailbot wrote nothing and asked
  again at every check).
- **A spent budget ends the check** (B): the mails left are counted
  `unclassified` and the run is done, so the daily resync goes on; a
  later manual resync takes them. A paused classifier (transient) waits
  for the next cycle instead (Mailbot counted each mail `label_failed`).
- **The mail is fetched to be classified** (B): `has_unsubscribe` is
  not stored, and the fetch is one call per classified mail, bounded by
  `INDEX_PER_CYCLE`.

### Dropped

- The `resync` SSE event: job events replace it.
- The repetition of full cycles every 2 s while a backlog remains: the
  inventory runs once per resync; the label check continues at the
  normal poll interval.

## Design

### Configuration (`app`)

| Variable | Default | Bounds |
| --- | --- | --- |
| `RESYNC_INTERVAL_HOURS` | 24 | 0..=168 (`0`: manual only) |

Passed in `SyncPolicy { resync_interval: Option<Duration> }`. README
Configuration table and `.env.example` gain the line. Constants:
inventory limit 500,000 ids per listing, 500 labels re-applied per pass
and account; classifications per pass bounded by `INDEX_PER_CYCLE`.

### `domain`

- `ResyncState { requested_at, classify: bool, started_at,
  inventoried_at, last_done_at, label_after }` (all `Option<DateTime>`
  but `classify`, and `label_after: Option<MailId>`, the label check's
  cursor, B) and `ResyncPhase`, derived:
  - `Idle`: nothing requested, not due;
  - `Due { classify }`: `requested_at` set (`classify` from the
    request), or `last_done_at` older than the interval or unset
    (`classify = false`);
  - `Inventory { started_at }`: `started_at` set, `inventoried_at`
    unset (a cut run starts again here);
  - `LabelCheck { started_at }`: both set (B).
  A manual request on an automatic run in progress sets `classify` for
  the rest of that run (B): the pass reads `ResyncState::classify`
  itself, not the phase.
- `inventory_step(row, entry: Option<&Inventoried>, complete:
  InventoryComplete) -> ReconcileStep`, pure, reusing `MailUpdate`:
  - entry with a location, `complete.locations`, location differs →
    location (junk to inbox: `review = rescued`); entry with a read
    state, `complete.read`, differs (or stored `NULL`) → read; gone
    row seen → `clear_gone`;
  - no entry, `complete.present`, not gone → `MarkGone`;
  - otherwise `Nothing`.
  Matching by id, then by key (`match_listed`, unchanged).
- `label_check_step(row, box_tag: BoxTag, classify: bool) ->
  LabelStep` (B), `BoxTag` = `Tagged(key)`, `Untagged`, `Unknown`
  (listing cut or failed):
  `Tagged(key)` holds a live tag only; the caller maps a label of a
  deleted tag to `Untagged`.
  - `Tagged`, no category or `Unknown` category → `Adopt(key)`;
  - `Tagged`, a category → `Nothing`;
  - `Untagged`, category `Unknown` → `Nothing`;
  - `Untagged`, a category → `Relabel`;
  - `Untagged`, no category, `classify` → `Classify`; not `classify`
    → `Nothing` (counted `unclassified`);
  - `BoxTag::Unknown` → `Nothing`.
- `JobKind` constant `resync`.

### `ports`

- `MailProvider::inventory(limit) -> Inventory { mails:
  Vec<Inventoried { id, key: Option<MessageKey>, location:
  Option<Location>, is_read: Option<bool> }>, complete:
  InventoryComplete { present, locations, read } }`. Replaces
  `present()` (no production caller). Doc: Outlook lists every folder
  with `isRead` and `internetMessageId`; IMAP every folder with its
  flags (#27, #28).
- `MailProvider::tagged(keys) -> Tagged { items: Vec<(ProviderMailId,
  String)>, complete: bool }` (B).
- `ResyncRepository` (on `Store`): `get(account)`, `request(account,
  at, classify)`, `start(account, at)`, `inventoried(account, at)`,
  `label_progress(account, after: MailId)` (B: sets the cursor only
  while a run is started), `done(account, started_at)`: sets
  `last_done_at = started_at`, clears the run (cursor included), and
  clears `requested_at` only when `requested_at <= started_at` (a
  request made during the run stays and starts another). `start`
  clears the cursor when it starts a run, keeps it when one resumes.
- `MailRepository` gains:
  - `inventory_rows(account, after: Option<MailId>, limit) ->
    Vec<ReconcileRow>`: every non-pending row of the account, by id,
    in pages of 1,000;
  - `label_rows(account, since, after, limit) -> Vec<LabelRow>` (B):
    rows received since the window, not trash, not gone, not pending,
    with `category`, `provider_id`, `message_key`, `location`, `subject`,
    by id;
  - `adopt_category(id, expected: Option<Category>, key, audit) ->
    bool` (B): compare-and-set on the stored category;
  - `store_classification(id, StoredClassification, audit) -> bool`
    (B): the classifier's answer on a stored row whose category is
    still `NULL` (compare-and-set), tokens added.
  - `reconcile` is reused for the inventory writes.

### `gmail`

- `inventory`: `labels.list` (through the cache), then `messages.list`
  with `labelIds` and `includeSpamTrash=true` for `INBOX`, `SPAM`,
  `TRASH`, `SENT`, each user label not under `Mailbot/`, and `UNREAD`;
  then every id (no query). Each id's label set feeds the existing
  `location_of`. A listing over the limit sets the matching flag false:
  any location label cut → `locations: false`; `UNREAD` cut → `read:
  false`; all ids cut → `present: false`. Errors and retries as
  `list`.
- `tagged`: keeps its listings, returns `complete: false` when a label
  reached its cap (B). A mail carrying several `Mailbot/*` labels gets
  the one whose key is among the keys asked (case-insensitive), so the
  label of a deleted tag never hides a live one.

### `sqlite`: migration `0013_resync`

- `CREATE TABLE resync (account_id PRIMARY KEY REFERENCES accounts ON
  DELETE CASCADE, requested_at, classify INTEGER NOT NULL DEFAULT 0,
  started_at, inventoried_at, last_done_at)`.
- `ALTER TABLE jobs ADD COLUMN counters TEXT` (JSON object of
  non-negative integers, NULL for kinds without counters).

### `sqlite`: migration `0014_label_cursor` (B)

- `ALTER TABLE resync ADD COLUMN label_after INTEGER`: the id of the
  last mail the label check of the run in progress handled (a
  `mails.id`, no foreign key: a deleted mail only moves the cursor's
  meaning to "after this id").

### `application`

#### Scheduling

`SyncAll` reads each account's `ResyncState`; a `Due` or running
account gets a full pass (`SyncAccount` with `PassKind::Full`), the
others the incremental pass. Accounts stay concurrent, but the cycle
waits for every pass: an account's full pass (one to two minutes for
100,000 mails, once a day) delays the next cycle of the other accounts
and a manual sync. The full passes have since moved out of the cycle,
into a resync loop of their own: see
`2026-12-11-resync-outside-cycle-design.md` (#124).

#### Full pass (`SyncAccount`, `PassKind::Full`)

1. Open, resume `pending` (unchanged).
2. `Due` → `resync.start(now)`.
3. `Inventory` phase:
   1. List inbox and junk over `max(window(inbox), window(junk))`,
      limit 20,000 (Mailbot's full pass).
   2. `Reconcile` on those listings, without `locate` (vanished
      candidates are left to the inventory).
   3. Index as today.
   4. `reconcile_from = now`; `provider.inventory(500_000)`; rows
      through `inventory_rows` in pages; `inventory_step` per row,
      written with `mails.reconcile` (compare-and-set, `touched_at`
      guard, pending skipped), audit as `Reconcile` (`moved`,
      `rescued`, actor `mailbox`); `MarkGone` sets `gone_since`, no
      audit. Counters `moved`, `read`, `gone`, `back`,
      `inventory_cut` (a flag false).
   5. Not cut, not ended → `resync.inventoried(now)`, also when the
      inventory was cut or failed (its flags say what was not
      concluded; the label check has its own).
4. `LabelCheck` phase (B), in the same pass once inventoried, only when
   the pass left no indexing backlog. A pass that resumes in this phase
   lists and reconciles as an incremental pass (2 days, `locate` on),
   indexes, then checks. `provider.tagged(all keys)`; rows through
   `label_rows` over `max(window(inbox), window(junk))`;
   `label_check_step`:
   (a mail whose classification was rejected or given up is not asked
   again for `LABEL_RETRY_DAYS`: see
   `2026-12-12-label-check-remember-rejections-design.md`)
   - `Adopt(key)`: category written, actor `mailbox`, action
     `classified`, changes `category` before → after; no entry when the
     row had no category (Mailbot's split);
   - `Relabel`: `Mode::applies(LabelCheck)` → `set_tag`, counted
     `labeled`; else counted `simulated`; at most 500 per pass;
   - `Classify`: shared with `ProcessMail`'s classifier step (body
     fetched when not stored, budget and pause apply, a paused
     classifier ends the phase for this pass), classification stored
     with actor `claude`; label written when
     `Mode::applies(Reclassify)` and not trash; at most
     `INDEX_PER_CYCLE` per pass; counted `classified`,
     `label_failed`. Refused → `Unknown` stored. Over budget → the
     rest counted `unclassified`, the phase ends as done. Paused or
     unavailable → the phase continues next cycle (bounded since #128: see
     `2026-12-11-resync-classifier-stall-design.md`).
   A `tagged` failure: warn `label_listing_failed`, counted
   `label_failed`, phase ends as done. A failed write on one mail
   counts `label_failed` and the check goes on; it is not a remainder.
   Remainder over a cap → the phase continues next cycle (normal
   interval), with a fresh `tagged`.
   Since #140 the check runs after the lock mirror and the pass record,
   outside the account's lock: it walks only the rows up to an id
   ceiling read before `tagged`, and re-reads each row before `set_tag`
   (see `2026-12-11-label-check-outside-lock-design.md`).
   The check walks the window once per run: rows are read after the
   run's cursor (`label_after`), and a pass that stops before the end
   (a cap reached; the classifier paused, unavailable, unreadable, or
   failing on a mail with tries left) stores, with `label_progress`,
   the id of the last row handled before the one it could not handle.
   The next pass resumes after it; a stop does the same. A mail the
   classifier rejects, or gives up on, counts `label_failed` and the
   walk moves on: it is asked once per run. Each row is thus counted
   once per run (a row retried after a stop before it is counted when
   it is handled). A classifier paused at the start of a pass that
   classifies: the pass skips the check, without listing the labels,
   and keeps the cursor. Failed writes do not use the caps: only a
   label written counts toward the 500, and only a classifier call
   made toward `INDEX_PER_CYCLE`. Each mail fetched to be classified
   takes one of the sync's slots, as indexing does.
   Since #129 the label check stores the cursor, stall and abandon
   itself, in one checkpoint (see
   `2026-12-11-label-check-checkpoint-design.md`).
5. Done → `resync.done(started_at)`.
6. Lock mirror, finish (unchanged).

Provider errors end the pass as today (`Reconnect`, `Unavailable`); a
stop cuts it. Phases are persisted, so a cut or a restart resumes at
the phase, never mid-listing.

#### `RequestResync`

Serialized like `RequestSync`: `resync.request(now, classify = true)`
for every connected account; one waiting job shared by concurrent
requests (`StartJob(resync, total = accounts)`); `waker.wake()`. The
scheduler runs the job while any account it covers has a run, one
`step` per account done, and fills `counters` (sum of the accounts).
A restart marks the job `interrupted` (jobs spec); the persisted runs
continue without it.

### `http`

- `POST /api/v1/sync/resync` → 202 `JobStartedDto { job_id }`.
- `JobDto` gains `counters: Option<Map<String, u64>>`, documented per
  kind (`resync`: `new`, `moved`, `read`, `gone`, `back`,
  `inventory_cut`, `inventory_failed`, `labeled`, `adopted`,
  `classified`, `unclassified`, `simulated`, `label_failed`).
- `api/openapi.json` and the client's generated code regenerated in
  the same commit.

### Logs

One info line per account and phase with non-zero counters; warn codes
`inventory_cut`, `label_listing_failed`; never a mail id, subject or
address.

## Bounds and quota

| What | Bound |
| --- | --- |
| Inventory listings | 500,000 ids each; over it, the matching flag is false |
| Labels re-applied | 500 per pass and account |
| Classifications | `INDEX_PER_CYCLE` per pass, monthly budget |
| `locate` | none in a full pass |
| Frequency | `RESYNC_INTERVAL_HOURS`, plus manual requests |

Gmail cost for a mailbox of 100,000 mails (30,000 in the inbox, 20
folders holding 20,000, 5,000 unread, ten `Mailbot/*` labels), at 5
units per `messages.list` page of 500:

| Step | Calls | Units |
| --- | --- | --- |
| Window listings with unread | about 30 | about 150 |
| Every id | 200 | 1,000 |
| Location labels and `UNREAD` | about 200 | about 1,000 |
| `Mailbot/*` labels (B) | about 200 | about 1,000 |
| Lock label | 1 | 5 |
| **Total** | **about 650** | **about 3,200** |

About one to two minutes sequentially, once a day. Re-applied labels
add 5 units each (`messages.modify`): a pass that also re-applies its
500 labels adds 2,500 units, about 5,700 for the whole pass.

Measured on 2026-12-10 in the Google Cloud console of a real project
(#132): 1,200,000 units a minute per project and 6,000 units a minute
per user (previously 15,000, the figure this spec first used). A full
pass with relabelling on a large mailbox stays under the per-user
limit, with little margin; past it, Gmail answers 429, the adapter
retries, and a pass that still fails ends as `Unavailable` and resumes
at the next cycle. The test account's own passes peaked at about 90
units a minute.

## Tests

No network: `FakeMailProvider` (`inventory` with its three flags,
`tagged` with its flag, a way to cut each), `InMemoryMails`,
`InMemoryResync`, `FixedClock`. Expected behavior from Mailbot's tests
where they exist (`test_audit_worker.py:226-245`), from this spec
otherwise.

- `domain`: `ResyncPhase` per state; `inventory_step` each rule
  (location from each place to each place, junk to inbox `rescued`,
  read from `NULL`, `MarkGone`, `clear_gone`, each flag false →
  nothing concluded for it); `label_check_step` each rule.
- Scheduling: due by interval, by request, never with interval `0`
  unless requested; a request during a run keeps `requested_at` and
  runs again; a restart in `Inventory` restarts the phase; full pass
  only for due accounts.
- Full pass (A):
  - an old row archived in the box → archive, `moved` by `mailbox`;
  - a row moved folder to folder → new `Folder(path)` (#117);
  - a row in the trash deleted for good → `gone_since`; listed again →
    cleared;
  - inventory `present: false` → no `gone_since`; `locations: false` →
    no location written, read state still written;
  - `touched_at >= reconcile_from` → not overwritten; pending → untouched;
  - no `locate` call in a full pass;
  - dry-run → applies the same way;
  - a stop during the inventory → cut, phase kept.
- Label check (B):
  - adopt with an `Unknown` category → entry by `mailbox`, `unknown →
    key`; adopt with none → no entry (Mailbot 226-245);
  - relabel in active → `set_tag`; in dry-run → no call, `simulated`;
  - classify only when `classify`; stored in dry-run, label not
    written; trash row never relabelled; `Unknown` never classified;
  - a mail past the `tagged` cap → nothing;
  - `tagged` failure → `label_failed`, run done;
  - caps → remainder next cycle; indexing backlog → phase waits.
  - the cursor: a pass resuming with `label_after` starts after it;
    rejected mails at least the cap → each asked once, the run ends,
    `label_failed` the number of them; a mail failing with tries left
    is retried next pass, given up at the third try, the mails after
    it classified in the same passes as otherwise; dry-run over two
    passes counts `simulated` once per mail; a classifier paused at
    the start → no `tagged` call, cursor kept;
  - a provider end or a stop during the check keeps the run (started
    and inventoried, not done);
  - a label of a deleted tag → relabelled (category) or classified
    (none, on request); a label in another case → adopted as the live
    key;
  - refusal → `Unknown` stored; over budget → `unclassified`, run done;
    paused → run stays in `LabelCheck`;
  - a failed `set_tag` → `label_failed`, the others go on, run done;
  - a pass resuming in `LabelCheck` lists incrementally, then checks;
  - a manual request during an automatic run classifies in that run;
  - inventory cut or failed → the label check still runs.
- Job: shared by concurrent requests, counters summed, one step per
  account.
- SQLite: `resync` repository (`done` keeps a later request;
  `label_progress` with and without a run, cleared by `start` and
  `done`; migration 0014 keeps the rows),
  `inventory_rows` paging, `label_rows` filters, `jobs.counters`, the
  migration keeps existing rows.
- Gmail: `inventory` from recorded, invented `messages.list` pages per
  label (location priority, nested folders, cut flags); `tagged` cut
  flag.

## Documentation

- README: the resync (daily, manual, what it fixes, cost, dry-run), the
  new variable, the lock mirror and reconciliation limits updated.
- Gmail adapter README: `inventory`, `tagged`'s flag.
- Reconcile spec "Non-goals" and lock mirror spec "Known limits":
  point to this spec.

## Left to other issues

- #32 (PR C): remove rows whose `gone_since` is older than 12 h and
  confirmed by a later complete inventory; 10 % breaker over rows
  outside trash and junk; and in `MirrorLocks`, a locked row absent from
  a complete `locked_ids` is located first: `NotFound` → `gone_since`,
  no `unlocked` entry (comment).
- #27, #28: implement `inventory` (comment).
- #33: share `label_check_step` and the adoption write (comment).
- #44: the "no rule matches" condition of the classify branch
  (comment).
- #113: `history.list` for continuous tracking (comment).
- #119: unchanged; the inventory has its own flags (comment).
- Client: resync button and counters after #77 (comment on the client
  issue).
- Re-applying labels with `batchModify` (new issue).

## Left to the builder

- Module names; whether the inventory step is a module of `sync` or of
  `Reconcile`.
- The exact log fields.
