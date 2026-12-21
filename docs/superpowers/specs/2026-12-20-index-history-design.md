# Index history

Issue #31, part of phase 4 (#4). For an account whose history switch is
on, a background task indexes the mail the sync pass never reads: the
archive, the user's folders or labels, and the inbox older than the
sync window. Without Claude, without rules, without writing to the
mailbox.

Branch `feat/index-history`. Closes #31.

## Intent

The sync pass (#18, #30) reads three folders over a window: Inbox and
Sent over `max(INDEX_DAYS, BACKFILL_DAYS)`, Junk over `JUNK_DAYS`.
Everything else stays out of the index, so search and the unified
mailbox only know recent mail. Mailbot's "Indexer tout l'historique"
(README lines 332-339, `index_history`, `app/worker.py:1579`) fills that
gap, per account, on demand, because the first pass on a large mailbox
takes hours and grows the database.

### What #31 adds over the windowed indexing

Settled before the rest, since the two overlap:

- **Inbox older than the window.** Raising `INDEX_DAYS` (up to 3650)
  already stores old inbox mail without Claude. But it is global to
  every account, and one listing is cut at 20,000 mails. The history
  pass makes it a per-account choice with no such cut.
- **Archive and folders or labels.** No pass reads them today. This is
  the real gap, and the main reason for #31.
- **A daily rescan.** A mail a provider filter files straight into a
  label never reaches the inbox, so no sync pass sees it.
- **Not added:** the relocation of known mails, the trash lookup, and
  the prune of gone mails, which Mailbot's history pass also did. The
  full resync's inventory (`application/src/sync/inventory.rs`) already
  does all three. They are dropped from #31 (see Dropped).

## Goals

- An account with `history_enabled` gets, in the background, every
  unknown mail of its inbox (older than the sync window), archive and
  folders stored, read state and location as in the mailbox, with no
  Claude call.
- A pass runs to the end, then again once a day; after a failure, again
  30 minutes later.
- Each pass is a job (`history_index`) with live progress over SSE.
- The account carries the lasting state (running, total indexed, last
  run, last complete pass, next run, error), exposed in `AccountDto`.
- Switching the history on starts a pass at once; switching it off
  stops the running pass at its next checkpoint.

## Non-goals

- A client screen: the API only. Client screens wait for the UI style
  discussion (#77).
- Outlook and IMAP: no adapter exists yet. They get the history pass
  for free once they implement `MailProvider::inventory` (#27, #28).
- An incremental rescan (Gmail `historyId`): see Left to other issues.
- Classifying the indexed mails with Claude: the AI backfill (#50).
- Sent, drafts, chats, junk and trash: Sent and Junk are the sync
  pass's; drafts, chats and trash are never indexed.

## Anti-goals

- A mail the sync pass must classify (an inbox mail inside the window,
  new or deferred while the classifier is paused) stored without
  Claude by the history pass.
- A history pass that holds the account for hours, so the sync pass
  stops reading new mail.
- Anything written to the mailbox, or any action taken, by the history
  pass.
- An account that needs reconnecting left marked in error by the
  history pass for good, or a history error that hides the sync's.
- Provider error text or mail data stored in the account's history
  error.

## Mailbot's behavior (reference)

From `legacy-reader` (all paths in the Mailbot repository):

- A separate asyncio task (`worker.history()`, `app/worker.py:1559`),
  started with the server, not part of the sync pass. It walks the
  accounts one at a time, runs `index_history` on each account whose
  `history_due` is now or past, then waits up to 60 s, or until the
  switch changes.
- `history_due` (`app/worker.py:1547`): off, none; a complete pass
  (`history_done >= history_run`), `done + 1 day`; an error,
  `run + 30 min`; otherwise now (never run, interrupted, re-enabled).
- Listing: `provider.list_history(before, 500_000)`, where `before` is
  `now - max(INDEX_DAYS, BACKFILL_DAYS)`. Gmail lists `in:inbox
  before:<epoch>`, then each user label (the tool's own excluded), then
  the rest as archive, all with `-in:sent -in:drafts -in:chats`
  (`app/providers/gmail.py:119-135`). No cursor: each pass lists the
  whole mailbox again and skips known mails.
- It relocates known mails whose folder changed, marks the known mails
  found in trash, and matches Outlook ids by Message-ID
  (`app/worker.py:1594-1630`).
- No per-cycle quota. Mails are fetched one by one in list order; every
  25 mails it re-reads the account and stops if the switch is off or
  the account is gone, and flushes `history_indexed` and
  `history_remaining`.
- A fetch error is counted and skipped; 10 in a row abort the pass.
- Stored: `source = "history"`, folder as listed, read state, lock,
  `authenticated`, headers, body; `category` set when the mail carries
  a live Claude label, otherwise none ("Indexé sans IA"). No Claude,
  no rule, no action, nothing written to the mailbox.
- End of a complete pass: `history_done = now`, `history_remaining = 0`,
  then `prune_gone`. Failed mails give a complete pass with
  `history_error = "N mail(s) illisible(s) : …"`; they are retried the
  next day, being still unknown.
- Abort: `history_error = error_text(e)`, `history_done` not set.
- `PUT /api/accounts/{id}/history {enabled}`: on, clears `history_done`
  and `history_error` (a new pass at once, known mails skipped); off,
  only clears the switch; audited only on change; wakes the task.
- `GET /api/history`: per account, enabled, running, indexed,
  remaining, last run, done, error, next run. SSE `history` events
  carry `running` and `remaining`.
- No Mailbot test covers `index_history`, `history_due` or
  `list_history`. `tests/test_audit_api.py:226-230` pins the audit of
  the switch, already ported (#17).

## Approaches

The task is separate from the sync pass in every approach: it runs to
the end of the mailbox, which a per-cycle quota and a per-folder
`sync_state` cannot express for a set of labels that changes.

1. **Reuse `MailProvider::inventory`** (chosen). The inventory already
   lists every mail of the mailbox with its location, up to 500,000, for
   the full resync. The history pass keeps the unknown mails located in
   Inbox, Archive or a folder. No port change; Outlook and IMAP get it
   with their inventory. Costs: the inventory carries no date, so a
   guard after the fetch skips an inbox mail inside the sync window
   (one wasted fetch for a few recent mails); and it lists Sent, Junk,
   Trash and the unread set too, about twice the pages a targeted
   listing needs, once a day.
2. **A new `list_history(before, limit)` port method**, as Mailbot.
   Targeted listing, dates and exclusions at the source. Dropped: a
   second walk of the mailbox in every adapter, duplicating the
   inventory's label logic, two listings to keep in agreement.
3. **The history as more folders of the sync pass**, with
   `INDEX_PER_CYCLE`. Dropped: it contradicts a pass that runs to the
   end, and needs a `sync_state` row per label.

## Decisions

### Kept from Mailbot

- A separate background task, one account at a time, outside the sync
  pass.
- Due rule: off, never; complete, the next day; failed, 30 minutes
  after the failure (Changed from Mailbot); otherwise at once.
- The scope: inbox older than the sync window, archive, user folders or
  labels. Sent, drafts, chats, junk and trash excluded.
- The whole mailbox listed on each pass, known mails skipped; no cursor.
- No quota per pass. A checkpoint every 25 mails re-reads the account:
  switch off or account gone stops the pass.
- A fetch error counted and skipped; 10 in a row abort the pass.
- Stored with the read state and location as in the mailbox, the live
  tag adopted (same rule as `ProcessMail`), otherwise no category. No
  Claude, no rule, no action, no audit entry per mail.
- Switching on clears the last complete pass and the error, even when
  already on (a "run again" for the client); switching off stops the
  pass and deletes nothing. The audit stays on change only (#17).
- A complete pass with failed mails: complete, the error notes the
  failures, the failed mails are retried the next day.

### Changed from Mailbot

- The listing is the inventory (Approaches, 1), not a dedicated
  listing. The sync window applies after the fetch: an inbox mail whose
  `received_at` is inside `SyncPolicy::window(Inbox)` is skipped, left
  to the sync pass.
- Mailbot's own tag labels stay out, as the inventory already does.
- A retry counts from the failure, not from the start of the pass: a
  pass that ran for hours before it aborted would otherwise be due
  again at once. An aborted pass sets `run_at` to the abort time
  (`AccountRepository::fail_history`), so `run_at + 30 minutes` is the
  due time; `run_at` is the start of a pass only until it ends badly.
- A mail the account sent itself is skipped by the sender's address
  (exact address, case ignored). Gmail locates a sent mail that carries
  a user label in that label, not in Sent, so `Location::Sent` alone
  does not catch it; `location_of` stays as it is, the #30 spec relies
  on it. Aliases are not caught.
- Every listing of the Gmail inventory (label sources, user labels,
  unread and all mail) carries `-in:drafts -in:chats`, so drafts and
  chats never look like archive, labelled or not. No stored
  mail is a draft or a chat, so the resync's prune is unaffected.
- The history pass never takes the account's pass lock. The sync
  cycle skips an account whose lock is held (`try_account`,
  `application/src/sync/all.rs:94`), so a lock taken chunk after chunk
  could keep an account from syncing for hours. The two passes do not
  store the same mails: the sync pass lists only Inbox, Junk and Sent
  inside its window, and the history pass skips those. In the rare
  race (a mail moved into the inbox between the two reads), the
  history insert hits `UNIQUE (account_id, provider_id)`, which
  `MailRepository::insert` already reports as `Inserted::AlreadyKnown`:
  the mail counts as known. Mailbot's history
  ran outside the sync's `api_lock` too.
- A provider error of kind `Reconnect` aborts the pass with that error
  code; the history pass does not mark the account (the sync pass
  does). The next try is 30 minutes later, as for any failure.
- A fetch `Unavailable` (rate limit, outage) does not abort at once:
  the pass waits and fetches the same mail again, up to 5 waits in a
  row for one mail. The wait is the provider's `retry_at` when it gives
  one, else 30 seconds doubled at each wait (30 s, 1 min, 2 min,
  4 min), capped at 5 minutes; a `retry_at` further than 5 minutes, or
  a sixth failure, aborts with `unavailable`. The wait is cut in
  1-second steps that check the stop signal, and the switch is checked
  after it. Mailbot aborted at the first error; the manual run on a
  real mailbox showed Gmail's per-user rate limit cut every pass after
  about 100 sequential fetches, so a large mailbox would have needed
  weeks of 30-minute retries. The inventory listing still aborts at
  once (the adapter retries each page already).
- The error is a code, not provider text: `reconnect`, `unavailable`,
  `listing_failed`, `too_many_failures` for an aborted pass;
  `mails_failed` for a complete pass with failed mails (the count is in
  the job); `listing_cut` for a complete pass over a cut inventory
  (more than 500,000 mails: what was listed is indexed).
- `source` stays a listing name: a history mail is stored with
  `source = 'inbox'`, since it is received mail and the `source` check
  allows only `inbox`, `junk` and `sent`. Mailbot's `'history'` would
  need a rebuild of `mails` for no reader today. `ai_outcome = NotAsked`
  already marks it as indexed without Claude.
- Progress is a job (`history_index`) plus lasting fields on the
  account, instead of `GET /api/history` and a `history` SSE event.
- The history pass ignores the sync pause and the dry-run mode: it has
  its own switch, and writes nothing to the mailbox.
- A shutdown stops the pass at its next chunk; the job is marked
  interrupted at the next start (`RecoverJobs`), and the pass, not
  complete and without error, runs again at once. Until it does, the
  account shows `running: false`: the job-to-account link lives only
  in memory.

### Dropped

- Relocation of known mails, the trash lookup, the Outlook id match and
  `prune_gone`: the full resync's inventory does them.
- `history_remaining` on the account: the job's `total - done` says it
  while running; once a pass ends, nothing is left by definition.
- `GET /api/history` and the `history` SSE event: `AccountDto` and
  `Event::Job`, `Event::AccountsChanged`.

## Design

### `domain`

- `HistoryState` on `Account`, next to `history_enabled`:

  ```rust
  pub struct HistoryState {
      /// Start of the last pass, complete or not.
      pub run_at: Option<DateTime<Utc>>,
      /// End of the last complete pass.
      pub done_at: Option<DateTime<Utc>>,
      pub error: Option<HistoryErrorCode>,
      /// Mails stored by history passes, all passes summed.
      pub indexed: u64,
  }
  ```

  `HistoryErrorCode` is a closed enum of the codes above, with `as_str`
  and `parse` (`application` already has a `HistoryError`, the
  `SetHistory` error).
- `HistoryState::next_run(enabled, now) -> Option<DateTime<Utc>>`: the
  due rule, pure, with the constants `HISTORY_RESCAN` (1 day) and
  `HISTORY_RETRY` (30 minutes), in this order:
  1. off: `None`;
  2. complete (`done_at` set and `>= run_at`): `done_at + 1 day`,
     whatever the error (`mails_failed` and `listing_cut` go with a
     complete pass);
  3. aborted (not complete, `run_at` set, an error set; `run_at` is the
     time of the failure): `run_at + 30 min`;
  4. otherwise (never run, stopped by a switch-off, a shutdown or a
     removed account, all without error): now.
- `JobKind::HISTORY_INDEX = "history_index"`.

### `ports`

- `AccountRepository`:
  - `set_history` (on): also clears `done_at` and `error`, whatever the
    previous value. Off: only the switch.
  - `start_history(account, at)`: `run_at = at`, `error = None`.
  - `record_history(account, indexed: u64, done_at: Option<..>,
    error: Option<HistoryErrorCode>)`: adds `indexed` to the total, sets
    `done_at` when given, sets the error. Called at each checkpoint
    (with `indexed` only) and at the end of a pass that ran through.
  - `fail_history(account, indexed, error, at)`: adds `indexed`, sets
    the error and `run_at = at` (the time of the failure), keeps
    `done_at`. Called when a pass aborts.
  - Names are the builder's.
- `MailProvider::inventory`: no signature change. Its doc says that
  drafts and chats are not part of it.

### `sqlite`: migration `0022_account_history`

`ALTER TABLE accounts ADD COLUMN` `history_run_at TEXT`,
`history_done_at TEXT`, `history_error TEXT`, `history_indexed INTEGER
NOT NULL DEFAULT 0`. The row mapper and the column list read them.

### `gmail`

`inventory`'s all-mail listing (`provider.rs`, the `all` query) adds
`q: "-in:drafts -in:chats"`.

### `application`

#### `IndexHistoryMail`

`application/src/mails/index_history.rs`, shaped like
`IndexSentMail`:

1. `mails.exists`: `AlreadyKnown`.
2. `provider.fetch`; a provider error returned as `ProcessError`.
3. Location `Sent`, `Junk` or `Trash` (the mail moved since the
   listing): `Skipped`. Location `Inbox` with `received_at` inside
   `window(Inbox)`: `Skipped` (the sync pass's). A sender equal to the
   account's own address (read through `deps.accounts.get`; `None`
   gives `AccountGone`): `Skipped`, whatever the location.
4. Insert: `source: Location::Inbox`, meta as fetched (read state,
   location, lock, sender, `dmarc_passed`, thread, recipients,
   subject), body cut to `BODY_MAX_CHARS`, `category` the adopted live
   tag or `None`, no classification, usage or action,
   `ai_outcome: NotAsked`, no audit entry. `Stored(MailId)`.

The tag adoption shares `ProcessMail`'s `adopted` helper.

#### `IndexHistory`

`application/src/history/` (one pass for one account):

1. `start_history`, start the `history_index` job (total unknown),
   publish `Event::AccountsChanged`.
2. `provider.inventory(INVENTORY_LIMIT)`. Error: abort with the mapped
   code. Keep the items located in Inbox, Archive or a folder; drop the
   items with no location and the known ones (`mails.known`, called in
   pages as `inventory.rs` `match_page` does, to stay under SQLite's
   variable limit). Set the job total. The filtered list of ids stays
   in memory for the pass (500,000 ids at most). The inventory is cut
   when `complete.present` or `complete.locations` is false: the pass
   indexes what it got and ends with `listing_cut`. The fetch gives the
   true location, so a mail placed wrongly by a cut location listing is
   still skipped if it is in Sent, Junk or Trash.
3. Chunks of 25: check the stop signal, re-read the account (gone or
   switch off: stop, not complete), run `IndexHistoryMail` on each mail
   (sequential, or with the sync's per-account concurrency: the
   builder's), `record_history` with the chunk's count, update the job.
   No account lock (Changed from Mailbot).
4. 10 fetch errors in a row: abort, `too_many_failures`. A `Reconnect`
   error: abort with that code. An `Unavailable` error: wait, then fetch
   the same mail again (see Decisions); abort with `unavailable` when
   the waits run out. A shutdown or a switch-off during a wait stops
   the pass, with the chunk's stored mails recorded. `NotFound` (the mail
   left the mailbox since the listing): counted as skipped, not failed.
   `Rejected` and `Failed`: counted as failed.
5. End: complete when every chunk ran. `record_history` with
   `done_at = now` and `mails_failed` or `listing_cut` when they apply.
   The job succeeds; an aborted pass fails its job, a stopped one
   (switch off, shutdown, account gone) is interrupted through a new
   `RunningJob::interrupt`, since `finish` only knows `Succeeded` and
   `Failed`. Publish
   `Event::AccountsChanged`.

Job counters: `indexed`, `skipped`, `known` (listed but already
stored), `failed` in the job's own field.

#### `SetHistory`

Wakes the history task on every call that switches the history on, and
on a change to off. The reset of `done_at` and `error` is in the
repository call. A call that switches it on publishes
`Event::AccountsChanged` even when the switch was already on, since
`next_run_at` moved; the audit entry stays on change only.

The indexed mails are the ones the AI backfill (#50) will offer to
classify (no category, `NotAsked`), as Mailbot's backfill offered its
"Indexé sans IA" mails. Nothing in the sync pass reads `NotAsked` rows
back: a mail the classifier could not answer for is not stored.

### `app`

`spawn_history`, next to `spawn_sync`: a loop over the accounts in
order, running `IndexHistory` for each one whose `next_run` is due,
then waiting until the earliest `next_run`, 60 s at most, or a wake
from `SetHistory`. It stops with the server's stop signal. No new
setting: the constants are Mailbot's.

### `http`

- `AccountDto.history: HistoryDto`:

  ```text
  running: bool             # a history job runs for the account
  job_id: Option<i64>       # that job, to follow on SSE
  indexed: u64
  last_run_at, done_at, next_run_at: Option<DateTime>
  error: Option<string>     # one of the codes
  ```

  `history_enabled` stays where it is.
- `running` and `job_id` come from a runtime map (account → running
  job), set by the task, like `SyncRuntime.running`.
- `api/openapi.json` and the client's generated schema regenerated.

## Tests

Expected behavior from Mailbot and this spec.

- `domain`: `next_run`, one case per branch of the due rule: off,
  none; never run, now; complete, a day after `done_at`; complete with
  `mails_failed`, a day after too; aborted with an error, 30 minutes
  after `run_at` (the failure time); stopped without error, now; a pass complete then a
  later aborted one (`done_at` older than `run_at`), 30 minutes after
  `run_at`. `HistoryErrorCode` round-trip, an unknown code rejected.
- `jobs`: `RunningJob::interrupt` saves and publishes the job as
  `interrupted`.
- `IndexHistoryMail` (fakes): an archived mail stored read state and
  location as fetched, `source` inbox, `NotAsked`, no audit entry; a
  live tag adopted, a dead tag ignored; an old inbox mail stored; an
  inbox mail inside the window skipped; Sent, Junk, Trash skipped;
  known mail not fetched; never calls the classifier; body cut.
- `IndexHistory` (fakes):
  - keeps Inbox, Archive and folder items of the inventory, drops the
    others and the known ones; job total set;
  - a complete pass sets `done_at`, adds the count to `indexed`, job
    succeeded, counters right;
  - one fetch error: counted, pass complete, `mails_failed`;
  - 10 errors in a row: aborted, `too_many_failures`, `done_at`
    unchanged; 9 then a success then 9: complete;
  - `Reconnect`: aborted with the code, the account's `last_error`
    untouched;
  - `Unavailable` on a fetch: waits (`retry_at`, or 30 s doubled up to
    5 min), fetches the same mail again; aborted after 5 waits or for a
    `retry_at` past 5 minutes; a shutdown or switch-off during the wait
    stops the pass;
  - a fetch `NotFound`: skipped, not failed;
  - inventory error: `listing_failed`; cut inventory: complete,
    `listing_cut`;
  - switch off between two chunks: stops at the checkpoint, not
    complete, job interrupted; account removed: same;
  - stop signal: stops, job interrupted;
  - the account lock is never taken (a held lock does not block the
    pass);
  - a duplicate insert (the fake store rejects a second insert of one
    id) counts as known, not failed;
  - no call that writes to the mailbox (`move_to`, `set_tag`,
    `set_read`, `set_locked`).
- `sqlite`: migration adds the columns with their defaults; `set_history`
  on clears `done_at` and `error` even when already on, off keeps them;
  `record_history` sums `indexed`.
- `gmail`: the inventory's all-mail request carries the drafts and
  chats exclusion (recorded request).
- `http`: `AccountDto.history` fields, `running` and `job_id` while a
  job runs; `PUT /history` on resets and starts a pass.
- `app`: the loop runs a due account, skips a disabled one, and wakes
  on `SetHistory`.

## Documentation

- `README.md`: a "History" section (what is indexed, off by default,
  daily rescan, retry, the cost of a first pass, no Claude); the
  `PUT /accounts/{id}/history` line; the job kind.
- `server/crates/adapters/sqlite/README.md`, if it lists migrations.
- The accounts spec's out-of-scope line for #31 left as history.

## Left to other issues

- Incremental rescan through Gmail's `historyId`, if the daily full
  listing costs too much: to file.
- The client screen for the history: after #77.
- Classifying indexed mails with Claude: #50.

## Left to the builder

- Names of the repository methods, the runtime map and the module.
- Sequential fetches or the sync's per-account concurrency inside a
  chunk.
- Whether the checkpoint's account re-read shares a helper with the
  sync pass.

Calls made by the spec's author after the builder check (correct them
in review if wrong): no account lock, duplicates counted as known; the
due rule's order; a cut inventory (`present` or `locations`) indexed
then marked `listing_cut`; items with no location dropped; `running`
lost on restart until the pass starts again; `AccountsChanged` on every
switch-on.
