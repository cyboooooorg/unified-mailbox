# sqlite

The SQLite adapter of the server: it opens the database, runs the
migrations and encrypts the account secrets. It implements the
repositories of `ports`, added with the use cases that need them (so far
devices, jobs, settings, tags, trusted senders, known senders, the
audit log, accounts and processed mails). Only this crate and `app` know `sqlx`.

## Usage

```rust
use sqlite::{Store, StoreConfig};

let store = Store::open(StoreConfig {
    database: data_dir.join("mailbox.db"),
    key_file: data_dir.join("secret.key"),
})
.await?;
// …
store.close().await;
```

`app` builds `StoreConfig` from its configuration; the crate reads no
environment variable.

## Connection

- One file. Two pools on it: a write pool of a single connection, so
  the server's own writes never compete for the lock, and a read pool
  with `PRAGMA query_only = ON`.
- Every connection: `journal_mode = WAL`, `synchronous = NORMAL`,
  `foreign_keys = ON`, `recursive_triggers = ON`, `busy_timeout` of 5
  seconds.
- Never `INSERT OR REPLACE` into `accounts`: the replaced row gets a new
  id and its mails, muted threads and sync state go with it by cascade.
  Use `INSERT … ON CONFLICT … DO UPDATE` instead, everywhere.
- The database file is created with mode `0600`; SQLite gives the
  `-wal` and `-shm` files the same mode. An existing file keeps its mode.
- `Store::close(&self)` runs `PRAGMA optimize`, then closes both pools.

## Migrations

- `migrations/NNNN_<name>.sql`, embedded in the binary and run by
  `Store::open` before anything else. sqlx records them in
  `_sqlx_migrations`.
- A migration that has reached `main` is never edited: a change is a new
  file. A migration that is not purely additive carries its data
  migration in the same file.
- Each phase adds the tables it needs with its own migration.
- Foreign keys are off while the migrations run, so a migration can
  rebuild a parent table (create the new table, copy, drop, rename) as
  SQLite's procedure for table schema changes requires: sqlx wraps each
  migration in a transaction, where `PRAGMA foreign_keys` is ignored,
  and dropping `accounts` with them on would cascade to its mails,
  muted threads and sync state. Do not rely on `-- no-transaction`: the
  SQLite driver of sqlx 0.8 ignores it. After the migrations,
  `Store::open` runs `PRAGMA foreign_key_check`, fails with
  `StoreError::ForeignKeyViolation { table }` (the table only, never row
  content) when a reference dangles, then turns foreign keys back on.
- `accounts` ids are `AUTOINCREMENT` (0008): a removed account's id is
  never given to a new one.
- 0009 adds the processing columns of `mails` (`ai_outcome`, `action`,
  `action_status`) and rebuilds `audit` for the `mail` resource, its
  `classified`, `moved` and `rescued` actions and the `actor_detail`
  column. The rule that `action` and `action_status` are set together is
  checked by `MailRepository::insert`, not by a `CHECK`.
- 0012 adds `mails.touched_at` (see Processed mails).
- 0015 rebuilds `audit` as 0011 did, with the `pruned` action added
  (rows copied, indexes recreated), and adds the prune columns of
  `resync` (see Resync state).
- 0016 rebuilds `audit` again with the `classification_abandoned` action
  added, and adds the classifier stall columns of `resync` (see Resync
  state).
- 0017 adds `mails.ai_tried_at`: when a classification of the mail was
  last rejected or given up (see Processed mails). No backfill.
- 0019 adds `resync.label_walked` (see Resync state). No backfill: a run
  in progress resumes without a mark.
- 0021 rebuilds `mails` so `source` accepts `sent`, for the mails the
  sync stores from the Sent folder (#30). No table references `mails`;
  the ids are copied, so the external content search index `mails_fts`
  is kept as it is, and the indexes and search triggers are recreated
  unchanged. It adds the partial index `mails_sent` (on `source`, where
  `source = 'sent'`), which the known-sender check uses to find the mails
  the user wrote.
- 0022 adds the history indexing state to `accounts`: `history_run_at`,
  `history_done_at`, `history_error` (a `HistoryErrorCode` string) and
  `history_indexed` (#31). Switching history on clears `history_done_at`
  and `history_error`.
- 0024 adds `resync.label_blocked_mail`, `resync.label_blocked_passes`
  (see Resync state) and `mails.lock_tries` (#191). No backfill: no
  mail counts as refused.
- 0030 adds `mails.moved_at`, `move_jobs` and `mail_moves` (see Moves), the
  first tables that reference `mails` and `jobs`: a migration that rebuilds
  one of those keeps its ids.
- 0032 adds `mails.action_origin` (see Processed mails), `claude_decision` for
  the actions already stored, and rebuilds `audit` for two action codes.
- 0037 rebuilds `mails` so its ids are `AUTOINCREMENT` (#302): the audit log
  outlives the mails and names them by id, so a deleted mail's id is never
  given to a new one. The next id also comes after those that the audit log
  and the resync state still hold for mails deleted before it. A later
  rebuild of `mails` keeps `AUTOINCREMENT` and its row of `sqlite_sequence`
  (renaming the new table keeps only the highest id copied).
- 0038 adds `move_jobs.trusted` (see Moves), NULL for the jobs already stored.
- `build.rs` makes cargo rebuild the crate when a migration file is
  added, since `sqlx::migrate!` does not watch the directory on stable.

## Stored values

- Timestamps: TEXT, UTC, fixed-width RFC 3339 with milliseconds
  (`2026-11-25T08:30:00.000Z`, see `sqlite::time`), so text order is
  time order. The code writes every timestamp from its clock; SQL never
  calls `now`.
- Booleans: INTEGER 0 or 1. Enums: the domain's stable codes, checked by
  `CHECK` constraints. Lists: JSON arrays in TEXT.
- No user-facing text: errors and audit entries hold codes.

## Devices

- `impl DeviceRepository for Store`: tables `devices` and
  `pairing_codes`, which hold only hashes (token, code), never a secret.
- `redeem_pairing_code` is one transaction on the single-connection
  write pool: the `UPDATE pairing_codes SET used_at …` guarded by
  `used_at IS NULL AND expires_at > now` gates the device insert, so two
  concurrent redemptions yield one device and a failed insert leaves the
  code unused.
- `insert_pairing_code` first deletes the codes that are used or expired.
- A stored name or date that no longer parses is a `RepositoryError`.

## Jobs

- `impl JobRepository for Store`: table `jobs` (kind, status, counters,
  optional total, error message in English, `created_at`,
  `finished_at`). There is no
  `updated_at`: the adapter has no clock and nothing reads it.
- `status` is checked by `CHECK`: `running`, `succeeded`, `failed` or
  `interrupted`. Counters are INTEGER, converted from and to `u64`; a
  stored negative value is a `RepositoryError`.
- `interrupt_running` marks the jobs left `running` by a stopped server;
  `delete_finished_before` prunes the finished ones and never touches a
  running job.

## Settings

- `impl SettingsRepository for Store`: table `settings`, key/value. So
  far the language, set with the time it was chosen; a stored language
  that does not parse is a `RepositoryError`.

## Accounts

- `impl AccountRepository for Store`: table `accounts`. Credentials are
  stored encrypted with the account id as context (`encrypt_secret`), so a
  blob copied onto another row is `Undecryptable`; NULL credentials mean
  the account must be reconnected. `rotate_credentials` replaces a value
  only when the row still holds the one it was derived from, so a late
  token refresh never undoes a reconnection, a reconnect mark or a
  removal; it writes no audit entry. `mark_for_reconnect` compares the same
  way: it clears only the credentials that were refused, or a value that
  still cannot be decrypted, and writes nothing otherwise. `removing_at`
  marks an account whose removal has started: `list` and `get` skip it,
  `find_by_email` and `removing` do not, and `upsert_connected` answers
  `Removing` without writing. `insert_connected` never replaces: it
  answers `Exists`, or `Removing` as above, without writing when the
  address has an account. Each other write and its audit entry share one
  transaction. `delete_mails` deletes at most `limit` mails per call
  (the FTS index follows through triggers); `delete` only removes an
  account being removed, cascading to its muted threads and sync state.

## Tags

- `impl TagRepository for Store`: table `tags` (key, name, color,
  description). A name clash, compared without case, is
  `NameTaken`. `delete` refiles the tag's mails to another tag or clears
  their category; `seed_if_empty` creates the default tags once;
  `mail_counts` counts the mails per tag.

## Trusted senders

- `impl TrustedSenderRepository for Store`: table `trusted_senders`, one
  lowercased pattern (address or domain) per row, with its `created_at`.
  `list` orders by `created_at`, then `pattern`; a stored pattern that no
  longer parses is skipped and logged (`warn`), so it does not hide the
  others; `delete` takes the stored text, so such a row can still be
  removed. `insert` answers `Exists` on a primary-key clash.
- `impl KnownSenders for Store`: `is_known` is one query. A sender is
  known when the user wrote to it (a mail of `source` `sent`, wherever it
  is now, whose `recipients` JSON array holds the address, compared
  without case), when one of its mails
  was rescued, when one was corrected away from `spam` (`corrected_from` is
  `spam`; its category no longer is, it is not flagged as phishing and not
  confirmed as spam), or when it has at least `KNOWN_MIN_MAILS` legitimate mails
  (DMARC passed, classified, category neither `spam` nor `unknown`, not
  phishing, not in junk), on any account. `exclude` leaves out the mail
  being judged, matched on account and provider id, from the rescued,
  corrected and legitimate-mail checks (not from the sent one: the judged mail is never
  a sent mail).

## Audit log

- `impl AuditLog for Store`: table `audit`. The writes of the other
  repositories insert their entry (`insert_entry`) in their own
  transaction, so a change and its entry are stored together or not at
  all.
- `list` filters, searches and pages newest first with an `id` cursor.
- `purge_before(cutoff, entry)` deletes the rows with `at < cutoff` (a
  row at the cutoff is kept) and inserts the purge's own entry, with
  `deleted` added to its details, in one transaction. The entry is
  written even when nothing was deleted.

## Processed mails

- `impl MailRepository for Store`: `insert` stores a mail with the
  classifier's answer and the planned action, and `record_action`
  records how the move ended. Each writes its audit entry in the same
  transaction; `insert` sets the entry's `resource_id` to the new id.
- `insert` answers `AccountGone` when the account is unknown or being
  removed, and `AlreadyKnown` (no audit entry) when the account already
  stores the provider id. An action without a status, or the reverse, is
  a `RepositoryError`.
- `record_action` sets `review_at` only when it sets a review; an unknown
  id is `RecordError::NotFound`.
- `action_attempts` and `action_retry_at` (0023) are the failures of a
  pending action and the time of its next try. `defer_action` writes
  them, only while the row is pending (else `RecordError::NotFound`), and
  changes nothing else; `pending` leaves out the rows whose time has not
  come; `record_action` clears `action_retry_at`.
- `action_origin` (0032) says who asked for the action: `claude_decision`, or
  `mute`, which dry-run does not hold back. It is NULL without an action.
- `muted_threads` holds the muted conversations: an account and a thread id. A
  row outlives the mails of its conversation, so that a late reply is still
  archived. `set_muted` writes its audit entry in the same transaction, and
  neither when nothing changes.
- `insert_unless_muted` reads `muted_threads` in the transaction of the insert.
  Muting writes that row first, then lists the mails to archive: a mail is
  either in that list or refused by the insert.
- `corrected_at` and `corrected_from` (0033) are set while the user's tag
  replaces another: when, and the category before the first correction, NULL
  when there was none. `impl CorrectionRepository for Store` reads the row and
  writes it in one transaction, with its audit entry. It turns a pending
  `claude_decision` into `none`, never a `mute`; a corrected tag also ends the
  action (`applied`) and stamps `touched_at`, since the mailbox already holds
  the tag. Deleting a tag ends the correction of the mails that find their
  first category again; a new classification or adoption ends it too.
- `left_out` (0034) is set on the mails the user took out of the statistics, and
  is the last column of `mails_list`, since the list filters on it. `leave_out`
  marks them with one `UPDATE … RETURNING`, which also gives the audit entries.
  No other write changes it: it goes with the row.
- `lock_states` lists the account's mails outside the trash that are
  locked here or in the mailbox, or whose provider id is in the given
  list (queried in chunks of 500). `mirror_lock` is a compare-and-set on
  `(locked, locked_remote)`: it writes the audit entry only when a row
  changed, and returns whether it did. `lock_tries` (0024) counts the
  passes in which the mailbox refused the mail for now: `lock_refused` writes
  it, `mirror_lock` sets it back to 0.
- `touched_at` (0012) is when the server last moved the mail itself:
  `record_action` writes it from the result's time, `reconcile` never
  does. It lets reconciliation tell a server write that raced its
  listing from a change made in the mailbox.
- `lock_states` skips rows with `gone_since` set: the provider no longer
  has them.
- `reconcile_rows` lists, newest first, the account's mails that are not
  pending and either have a provider id in the given listing (chunks of
  500) or sit in `inbox` or `junk`, were received at or after `since`
  and are not gone.
- `inventory_rows` pages the account's non-pending mails by id (`id >
  after`, `ORDER BY id`, `LIMIT`), gone rows included, with the same row
  mapping as `reconcile_rows`.
- `label_rows` pages the label check's rows by id (`after < id <=
  up_to`), sent mails (`source` `sent`) left out: they are never
  classified. `last_id` is the largest id of the account's rows in any
  state, the check's `up_to`; `label_target` re-reads one row's provider
  id, location, category, gone and pending state before a label write.
- `reconcile` is one guarded `UPDATE`: the row must still hold the
  expected location (with its folder path), provider id and read state,
  must not be pending, and `touched_at` must be unset or before
  `reconcile_from` (when the listing began). It writes only the fields
  of the update; a review sets `review_at` to `at`, `gone` sets
  `gone_since` to `at` or clears it. The audit entry goes in the same
  transaction, only when a row changed; it returns whether it did.
- `prune` removes a gone row with one guarded `DELETE`: `gone_since`
  must still equal the expected one, the row must not be pending, and
  `touched_at` must be unset or before `reconcile_from`. The FTS trigger
  removes the search entry. In the same transaction it writes the audit
  entry and adds 1 to the account's `resync.pruned_total` (`INSERT … ON
  CONFLICT DO UPDATE`), so a run cut after removing rows still counts
  them. When the `DELETE` removes nothing it writes nothing and returns
  `false`.
- `repair_received_at` rewrites a stored reception date with one
  guarded `UPDATE`, only while it is strictly before the floor or
  strictly after the ceiling (rows at either bound are kept), so it is
  idempotent. All dates are bound as `to_db` text. No audit entry;
  returns whether the row changed.
- `ai_tried_at` (0017) is when a classification of the mail was last
  rejected or given up (`ai_outcome` `rejected` or `failed`). `insert`
  writes it from `NewMail` (`ProcessMail` sets it at arrival for those
  two outcomes); `label_rows` returns it with `ai_outcome`, so the label
  check of a full resync can skip a mail it asked about recently.
- `remember_rejection` is a compare-and-set on `category IS NULL`: it
  sets `ai_outcome` (`rejected` or `failed` only) and `ai_tried_at`, and
  adds the call's tokens as `store_classification` does, leaving the
  model and billing alone. No audit entry: the category does not change.
  It returns whether a row changed.
- `mark_gone` sets `gone_since` when it is unset and `(locked,
  locked_remote)` still hold the expected pair; no audit entry.
- The audit entry's `actor.detail` is stored in `actor_detail` as a JSON
  object and read back (keys come back sorted).

## Moves

- `impl MoveRepository for Store`: what the user moved by hand, for Undo.
  `move_jobs` has a row per job (target, `undone_at`, and `trusted`, the
  pattern the job began to trust, which its undo removes), `mail_moves` one
  per mail (state, and where it was with its former review). They are deleted
  with their job or their mail.
- States: `waiting`, `moving`, then `moved`, `skipped` or `failed`; an undo
  turns `moved` into `undone` and `waiting` into `dropped`. A row still
  `moving` after a restart is a move nobody recorded: Undo leaves it.
- `begin` and `begin_undo` set the planned `action` of a pending mail to
  `none` and write `mails.moved_at`, before the mailbox is called: a listing
  asked for before that neither moves nor prunes the mail. `touched_at` is
  left alone, since it also says that a tag was written. The tag still to
  write stays pending.
- The new place, the row and the audit entry are written in one transaction.

## Search

- `mails_fts` is an FTS5 index over the `subject`, `sender`,
  `sender_name`, `body` and `summary` of `mails`, with the `unicode61`
  tokenizer and `remove_diacritics 2`: `equipe` finds `Équipe` and the
  reverse.
- External content: the text is stored once, in `mails`. Triggers on
  insert, delete and update of those columns keep the index in step, so
  no code path has to. A cascade from `accounts` cleans it too, and so
  does a row replaced by `OR REPLACE` (through `recursive_triggers`).
- Query it with `SELECT rowid FROM mails_fts WHERE mails_fts MATCH ?`;
  the rowid is `mails.id`.
- `MailListQuery.text` and `.from` read it. Each word typed is quoted, so
  that nothing in it is FTS5 syntax, and finds the words it starts. `from`
  looks at `sender` and `sender_name` only.

## Account secrets

- Each secret is stored as `[version 1][24-byte nonce][ciphertext]`,
  encrypted with XChaCha20-Poly1305 and the account id as associated
  data: a secret copied onto another account's row does not decrypt.
- The 32-byte key lives in its own file (`StoreConfig::key_file`). It is
  created with mode `0600` when missing; `Store::open` refuses a file of
  another length or readable by group or others.
- `Store::encrypt_secret` and `Store::decrypt_secret` take opaque bytes:
  the provider adapters serialize their own tokens or passwords. A
  secret that does not decrypt means that account must be reconnected;
  the others keep working.

## Resync state

`impl ResyncRepository for Store` keeps one `resync` row per account
(0013, removed with the account): `requested_at`, `classify`,
`started_at`, `inventoried_at` and `last_done_at`. `request` keeps
`classify` once true; `start` keeps an earlier `started_at`; `done`
clears the request only when it was made at or before the run's start,
so a request made during a run stays.

The label sync option (0018) adds two flags: `sync_labels`, the
request to check the labels of the whole index, and `run_sync_labels`,
what the run in progress was started with. `request` keeps `sync_labels`
once true; `start` moves it into `run_sync_labels` only when it begins
a run (it resets `sync_labels`, and a run in progress changes no flag)
and returns the run's flag, so a request made during a run waits for
the next one and a plain request during a sync run never makes the next
run a sync; `done` clears `run_sync_labels` and leaves `sync_labels`
alone.

The walked mark (0019), `label_walked`, is how far the label check of the
run in progress went when its cursor `label_after` is behind it (a pass
that ended with labels unwritten); no foreign key, like `label_after`.
`label_checkpoint` writes it when the checkpoint carries it
(`Some(None)` clears it); `start` of a new run and `done` clear it with
the cursor.

The blocked mail (0024), `label_blocked_mail` and `label_blocked_passes`, is
the mail the last blocked pass stopped at and the passes in a row that
stopped there. `label_checkpoint` writes both together when the checkpoint
carries them; `start` of a new run and `done` clear them.

`label_rows` takes an optional `since`: `None` reads the whole index
with no `received_at` bound, and every row carries its `received_at`.

The last prune (0015) is kept in columns, not JSON, for the `CHECK` on
the status: `prune_status` (`done`, `suspended` or `skipped`),
`prune_at`, `prune_kept`, `prune_missing`, `prune_removed`,
`prune_waiting`, `prune_accepted` (nullable) and `pruned_total` (`NOT
NULL DEFAULT 0`). `start` and `done` leave them alone.

- `pruned` writes the status, time and the four counts; never
  `pruned_total`, which each removal counts itself, and never the
  state's `accepted`: it sets `prune_accepted` to `NULL` only when told
  to clear it.
- `accept_prune` stores the confirmed number in `prune_accepted` when
  the stored prune is `suspended` with that many missing mails, and
  writes its audit entry in the same transaction; otherwise it writes
  nothing and returns `false`.
- The classifier stall of the run in progress (0016): `label_stalled_since`,
  `label_abandon_cause` (`permanent` or `stalled`) and `label_abandon_detail`,
  all nullable. The label check's cursor (`label_after`), stall and abandon
  are written by one statement, `label_checkpoint`, only while a run is in
  progress: a `None` field keeps what is stored, and a stored abandon is never
  replaced. A fresh `start` and `done` clear them; `clear_label_stalls` clears
  the stall of every row, never the abandon. `done` writes its optional audit
  entry (`classification_abandoned`) in the same transaction.
- `get` returns the prune state, with `pruned_total` as its `total`,
  once `prune_status` is set; `None` before. A first run cut after
  removing rows leaves `None` until a run ends: its total shows then.
