# Label sync on request

Issue #33, phase #4, roadmap #60. An option of the requested full resync
(spec `2026-12-10-full-resync-design.md`, #111) that extends its label
check (#131, specs `2026-12-11-label-check-*`,
`2026-12-12-label-check-*`).

Branch `feat/label-sync`. Closes #33.

## Intent

The user can ask that every `Mailbot/<tag>` label in the mailbox match
the category stored in the index. The index is the user's record: a
category they changed, or one a rule set, must show in the mailbox
even when the box says otherwise. Mailbot offered this as
"Synchroniser les étiquettes" (`sync_labels`).

The label check of the full resync already labels unlabelled mails and
adopts a box label for a mail without a category, but only over the
index window, and it leaves a label that disagrees with the category.
The label sync runs the same walk over the whole index and, on a
disagreement, lets the database win.

## Goals

- `POST /api/v1/sync/resync` with `{"sync_labels": true}` requests a
  full resync whose label check is a label sync.
- Over every stored mail outside trash and gone mails, with no age
  window:
  - a category and no live box label: the label is written;
  - a category and a different live box label: the label is replaced
    (new);
  - a live box label and no category (or `Unknown`): the category is
    taken from the box, as the label check does;
  - neither: nothing.
- Its label writes happen in dry-run too: a user-requested action.
- It resumes across passes with the label check's cursor and cap.
- The job reports replaced labels in a new counter, `relabeled`.

## Non-goals

- No Claude call beyond what the requested resync already does: the
  label check still classifies, within the index window only. An old
  mail with neither a category nor a label is left as it is.
- No separate lock pass: the lock mirror already ends every pass
  (#112).
- No removal of labels of deleted tags (see Decisions).
- No client screen: the option is in the API; the client gets it with
  the sync screens (#77).
- Outlook and IMAP: they have no provider yet; the rule lives in
  `domain` and `application` and applies to them when they get
  `tagged()` and `set_tag()`.

## Anti-goals

- A sync that deletes or moves a mail. It writes labels and categories
  only; `Move` is untouched.
- A sync that overwrites a category from the box when the row has one:
  the database wins.
- A sync that holds the account for long: it keeps the label check's
  cap of 500 writes per pass.
- A sync that counts a mail twice, or walks the mailbox twice in one
  pass.

## Mailbot's behavior (reference)

- `app/worker.py:1115-1173` (`sync_labels`), route in
  `app/main.py:387-394` (409 while running), rows from
  `app/db.py:1236-1242` (`messages_for_labels`: every row outside
  trash).
- Per mail (`worker.py:1141-1150`): category and no box label → label
  written; category and a different box label → label replaced,
  `conflicts` counted; box label and no category (or `inconnu`) →
  category from the box, a `mailbox` entry when a category changed;
  neither → nothing.
- Runs even in dry-run ("Action demandée par l'utilisateur : même en
  simulation"), and runs `sync_locks` afterwards.
- A failed write is counted and the walk goes on; an unreadable
  account is skipped.
- Tests: `tests/test_audit_worker.py:238-245` covers the box-to-database
  case and its audit only; the write path, `conflicts` and dry-run are
  untested.

## Approaches

Decided with the user on 2026-12-17, one question at a time.

1. **Cap and resumption.** Kept: the label check's 500 written labels
   per pass and per account, shared by every label write of the walk,
   resumed through the existing `label_after` cursor. Rejected: a
   higher cap when syncing (more quota per minute, a longer pass) and
   no cap (a pass of minutes, resumption untested).
2. **Counters.** Chosen: a new `relabeled`, labels replaced because
   they disagreed with the category, counted on a successful write;
   `labeled` and `label_failed` keep their meaning. Rejected:
   Mailbot's `conflicts` (disagreements found, written or not: a
   finding, not an action, the only counter of the job of that kind),
   and both counters (`conflicts - relabeled` repeats `label_failed`).
3. **Deleted tag.** A stored category cannot point to a deleted tag:
   `TagRepository::delete` refiles or clears the category in the same
   transaction. What remains is a `Mailbot/<deleted>` label in the box,
   which `box_tag` reads as no label. Chosen: the sync does nothing
   more for it. A mail that has a category gets its label written by
   `set_tag`, which also removes the dead one; a mail without a
   category is left. Rejected: removing dead labels in the sync (a new
   step and counter, a write Mailbot never did).
4. **One walk.** Chosen: with `sync_labels`, the label check of that
   resync is the sync: no window, one more step. Each mail is read once
   by one rule, so it is counted once, with one `tagged()` listing and
   one cursor. Rejected: the label check over the window, then a sync
   over the whole index (two listings, two cursors, mails of the window
   seen twice, a rule needed to count them once).
5. **Quota.** Estimated below; no throttling or split listing needed.

## Decisions

### Kept from Mailbot

- The four rules per mail, the database winning on a disagreement.
- Every stored mail outside trash, no age window.
- Written in dry-run: `ActionOrigin::LabelSync`, which already exists
  and `applies_in_dry_run`.
- A failed write is counted (`label_failed`) and the walk goes on; an
  account whose listing fails is skipped for this run (`label_failed`,
  as the label check does today).
- No Claude call for a mail with neither a category nor a label.

### Changed from Mailbot

- An option of the requested resync, not its own route and job: it
  reuses the resync job, its counters, its resumption, and its join
  rule for a request made before a round starts, instead of Mailbot's
  409.
- Capped at 500 written labels per pass, resumed over several passes;
  Mailbot wrote everything in one go.
- Gone mails and mails with a pending action are left out, as in the
  label check; Mailbot had neither notion.
- A label is "there" only if it belongs to a live tag: a dead
  `Mailbot/<deleted>` label counts as no label.
- The adoption audit stays the label check's: an entry by the
  `mailbox` actor only when the row was `Unknown` (Mailbot wrote one
  whenever a category changed, which for a row without a category
  here means no entry, as the label check decided in #131).
- Counter `relabeled` instead of `conflicts`.

### Dropped

- The lock pass after the sync (`sync_locks`): the lock mirror ends
  every pass.
- Mailbot's push of a category whose tag was deleted: that state cannot
  exist here.

## Design

### `domain`

- `LabelStep` gets `Replace(TagKey)`: the box carries a live tag other
  than the category's.
- `label_check_step` gets the sync as an input (a flag or a small
  enum, the builder's call). Without it, behavior is unchanged: a
  `Tagged(other)` box with `Some(Tag(k))` gives `Nothing`. With it, it
  gives `Replace(k)` when `other` differs from `k` (case-insensitive,
  as `box_tag` compares) and `Nothing` when they match. An `Untagged`
  box with no category outside the index window gives `Nothing`, not
  `Unclassified`: it is not counted, or a sync of a large index would
  report every old unlabelled mail as unclassified (our call; Mailbot:
  "neither: nothing"). Every other case is the same in both modes.
- `ResyncState` gets `sync_labels: bool`: the run in progress is a
  label sync.

### `ports`

- `ResyncRepository::request` takes the sync flag next to `classify`.
- The label check's row query covers the whole index when syncing: no
  `received_at` bound. Outside trash, not gone, no pending action, the
  id range and the page stay. Classification still needs the window:
  the row carries `received_at` (or the query says whether it is
  inside the window), so the walk classifies only rows inside it.

### `sqlite`: migration `0018_label_sync`

- `resync.sync_labels INTEGER NOT NULL DEFAULT 0 CHECK (sync_labels IN
  (0, 1))`, combined with OR on a new request as `classify` is.
- A run's scope is fixed when it starts: a request with `sync_labels`
  made while a run without it is in progress applies to the next run,
  never to the remaining walk of the current one (its cursor would
  skip the older rows). The request's flag moves into the run when it
  starts: `start` sets `run_sync_labels = sync_labels` and resets
  `sync_labels`, then returns the run's flag, which the pass takes as
  its own so the pass and the stored run never disagree. A run in
  progress changes no flag. `done` clears `run_sync_labels` and never
  touches `sync_labels`. So a sync requested during a run applies to
  the next run, and a plain request during a sync run never turns the
  next run into a sync.

### `application`

- `RequestResync::execute` takes the option (with `confirm_prune`,
  as a small options struct if the builder prefers) and passes it to
  `ResyncRepository::request`.
- `ResyncAll::kind` and `SyncAccount` carry `sync_labels` to the label
  check with `classify` and `label_after`.
- `LabelCheck` when syncing:
  - walks without the window;
  - `Replace(k)` writes through the same `label()` path as
    `Relabel(k)`: re-read the row, skip a gone, pending, trashed row,
    one whose category is no longer `Tag(k)` or touched since the
    listing; `set_tag(id, Some(k))`; counts `relabeled` on success,
    `label_failed` on a failure other than reconnect or unavailable;
  - every label write of the walk (`Relabel` and `Replace`) checks
    `ActionOrigin::LabelSync` instead of `LabelCheck`, so it applies
    in dry-run; a write after a classification keeps `Reclassify`;
  - `Classify` only for rows inside the index window;
  - the cap of 500 counts `labeled` and `relabeled` together.
- Without `sync_labels`, nothing changes.

### Job counters

`relabeled` joins the names summed in `ResyncAll::count` and listed in
the endpoint's documentation. `simulated` stays 0 for the writes of a
sync, since they apply in dry-run.

### `http`

- `ResyncRequest` gets `#[serde(default)] sync_labels: bool`, documented
  in the schema; the body stays optional.
- The endpoint's description names the option and `relabeled`.
- `api/openapi.json` and the client's generated code are regenerated
  in the same commit.

### Logs

The label check's end-of-pass log gains `relabeled` and whether the
pass was a sync.

## Bounds and quota

Gmail costs: `messages.list` and `messages.modify` 5 units each; 6,000
units per user per minute. The listing pages hold 500 ids; the label
list is cached.

| Per pass, 100,000 labelled mails | Calls | Units |
|---|---|---|
| `tagged()` listing (500 ids a page, about one page more per label) | ~200 | ~1,000 |
| Writes, at the cap | 500 `modify` | 2,500 |
| Total | | ~3,500, about 58 % of a minute's budget |

The writes are now grouped with `batchModify`; see
`2026-12-17-label-batch-modify-design.md` for the current write figures.

- Worst case, 100,000 mails to rewrite: 200 passes, about 3 h 20 at one
  pass a minute (`POLL_INTERVAL` 60 s), about 700,000 units in all, of
  which about 200,000 for the listing redone every pass.
- Usual case, a few hundred disagreements: one pass, 1,000 to 3,500
  units.
- Known limit lifted: `tagged()` now reports every tag key of a mail,
  so the sync cleans a mail carrying its category's label and another
  one; see `2026-12-17-label-listing-limits-design.md`.
- Known limit: a listing cut at the guard of 1,000,000 ids
  (`LISTING_LIMIT`; see `2026-12-17-label-listing-limits-design.md`)
  leaves the unlisted mails as `Unknown`, and they are left.

## Tests

Expected behavior comes from Mailbot's rules above and the decisions of
this spec.

- `domain`: `label_check_step` with the sync: disagreement gives
  `Replace`; same key in another case gives `Nothing`; every other case
  matches the label check's table; without the sync, disagreement still
  gives `Nothing`.
- `sqlite`: the whole-index query includes a row older than the window
  and leaves out trash, gone and pending rows; the request ORs the flag;
  a request during a run does not change the run's flag; `done` clears
  only the run's flag.
- `application`, against fakes:
  - an old mail with a category and a disagreeing label is relabeled
    and counted `relabeled`; one without a label is `labeled`;
  - in dry-run both are written; without the sync, the label check's
    writes are still `simulated` in dry-run;
  - an old mail with neither is left, uncounted, no classifier call; a mail in
    the window without either is classified as before;
  - the cap stops after 500 writes of both kinds together, and the next
    pass resumes after the cursor;
  - a failed write counts `label_failed` and the walk goes on;
  - a row changed since the listing is skipped;
  - a mail with a category and a dead tag's label is labeled (the dead
    label counts as none); one without a category and a dead label is
    left.
- `http`: the body with `sync_labels` reaches the use case; a body
  without it, or no body, does not sync.

## Documentation

- `README.md`: the resync section (option `sync_labels`, what it does,
  dry-run, cap and resumption) and the counter list.
- The endpoint's OpenAPI description.

## Left to other issues

- Removing labels of deleted tags from the mailbox, if wanted: not
  filed, the user chose to leave them.
- The client's resync screen (#77).

## Left to the builder

- The shape of the sync input to `label_check_step` and of the
  request options.
- How the requested and the running `sync_labels` are stored to keep a
  run's scope fixed.
- Whether the row query returns `received_at` or a window flag.
