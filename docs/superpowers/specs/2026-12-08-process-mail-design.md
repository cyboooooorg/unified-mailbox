# Process a mail: classify, decide, apply

Issue: #22 (phase #3, roadmap #60). Related: #23 (dry-run, next
branch), #18 (sync loop, the caller), #63 (`Category::Unknown`), #19a
(classifier port), #19b (Claude actor detail), #21 (classifier gate,
`MailFailures`), #24 (sender standing), #26 (audit log), #16 (mail
port), #17 (accounts), #44 (rules).

## Intent

Everything a sort needs exists in pieces: the `decide` rule
(`domain/src/decision.rs`), the classifier gate, the sender standing,
the mail port and its fake. Nothing ties them together and no mail is
ever stored. This step adds the use case that takes one new mail from
the mailbox to the database: fetch it, adopt the label it already
carries or classify it, decide, store, apply (unless dry-run), and
record the outcome, with its audit entries.

Nothing calls it yet: #18 lists the mailbox and calls it for each new
mail. There is no HTTP route and no client screen in this step.

## Goals

- `ProcessMail`, one use case per mail, testable without network.
- The mails repository (port, SQLite, in-memory fake) for what this use
  case writes.
- The mail audit entries written by Claude, with the Claude actor's
  detail.
- Dry-run honoured from day one: `DRY_RUN` defaults to true (#12), and
  in dry-run this use case makes no provider write at all, the tag
  included (Mailbot's `ai_action` returned before any provider call,
  W:720-721, W:742-743).

## Non-goals

- Listing the mailbox, picking new mails, the "recent" window, the
  concurrency, retrying deferred mails, resuming `pending` actions,
  calling `MarkForReconnect`, reconciling the mailbox, lock mirroring
  (#18).
- The runtime mode switch, its route, and the dry-run exceptions of
  user actions (#23).
- Rules (#44), muted threads (no route can mute a thread yet; its own
  issue applies `muted_thread_move`), confirmed-spam purge, manual
  actions, re-classification, the 90-day check.
- Any change to `decide` beyond tests.
- An SSE event for new mails: the issue that adds the mail list adds it.

## Anti-goals

- The model triggering an action: the code decides from the
  classification, through `decide`, from a closed list of moves.
- A permanent deletion, or a move to trash: `decide` never returns
  `Trash` or `Folder`.
- A dry-run check in the adapter: the use case decides which calls to
  make (gmail-adapter spec, Invariants).
- An audit entry for an action that was not applied (simulated or
  failed).

## Mailbot's behavior (reference)

From `app/worker.py` (W), `app/db.py` (DB) and their tests:

- `decide` (W:97-107): trusted → nothing; spam category at or above
  the threshold → spam; phishing at or above the threshold → spam;
  archive category → archive. `>=` comparison. Already ported, with
  two deliberate deviations (`decision.rs` doc): a trusted sender only
  counts when DMARC passed, and a trusted, DMARC-passed mail in junk
  is rescued to the inbox.
- `ai_action` (W:698-750): a refusal gets no label and no move; a
  locked mail is labelled only; the known-sender protection spares the
  spam move only, not the archive (W:739-740); the label and the move
  are one provider call; in dry-run the action is recorded with status
  `simulation` and the folder unchanged; an apply failure stores the
  mail with status `erreur`, never retried.
- `process` (W:469-605): fetch → (muted thread) → before-rule →
  adoption or classification (only for a recent mail) → after-rule or
  `ai_action` → one `INSERT OR IGNORE` with the audit rows. The
  provider action happens **before** the insert: a crash in between
  loses the classification and replays the action next cycle.
- Label adoption (W:493, W:124-127): a Mailbot label found in the
  mailbox, matched case-insensitively on the tag keys, is adopted
  without calling Claude, for old mails too; no action, no audit row
  (`tests/test_audit_worker.py:148`). A label of a deleted tag is kept
  raw as the category.
- Classifier failures: see #21's mapping (below).
- Audit of a new mail (W:537-548, W:138-145): one Claude row with the
  five classification fields `[null, value]`, plus `folder` when the
  action moved it and `review` on a rescue; a refusal records
  `category: [null, "inconnu"]`; no row for an adopted, old or
  unclassified mail; no folder change in dry-run
  (`test_audit_worker.py:162-167`). Action label priority:
  category, review, folder (DB:636-667).
- The classification fields stored: category, priority, needs_reply,
  is_phishing, spam_confidence, summary, reason, tokens, model,
  subscription; the reason text explains a refusal or a skip.

## Approaches

- **A. Store, then apply, then record the result** (chosen by the
  user). Two transactions: the mail and its classification are stored
  with the planned action `pending`, the action is applied, then its
  status and the new location are written. A crash between the two
  leaves a `pending` row #18 can resume; the classification, already
  paid for, is never lost.
- B. Mailbot's order: apply, then insert everything at once. One
  transaction and one audit row, but a crash or a failed insert loses
  the classification and replays the action.
- C. Apply inside the database transaction. Holds a SQLite write lock
  across network calls. Rejected.

## Decisions

### Kept from Mailbot

- The `decide` rule as ported, the threshold comparison, the
  known-sender protection on the junk move only.
- A refusal (`Refused` or `Truncated`) is stored as
  `Category::Unknown`, gets no tag and no move.
- Label adoption before classification, for old mails too, with no
  classifier call, no action and no audit entry.
- The tag is applied with the move; a locked mail gets its tag, never
  a move.
- A rescue from junk sets `review = 'rescued'`.
- An apply failure keeps the mail stored. Changed since by #182: a
  transient failure leaves the action `pending` and is retried (see
  "Retrying a transient failure"); any other marks it `failed`.
- No audit entry for an action dry-run did not apply, nor for a
  failed one; no entry for an adopted, unclassified or old mail, nor
  for one stored without AI (`over_budget`, `rejected`, `failed`):
  Mailbot wrote a Claude row only when Claude answered (W:537-540).
- `MailFailures` in memory.

### Changed from Mailbot

- **Order** (approach A): store with `pending`, apply, record. Two
  audit entries instead of one row: `classified` (classification) and
  `moved` or `rescued` (location), each in the transaction of the
  change it records.
- **A label that is not a live tag is ignored**: the mail is
  classified as if it had none, and the tag the classifier picks
  replaces it in the mailbox. Mailbot stored it raw, an orphan
  category #63 forbids.
- **Codes instead of French reasons**: `ai_outcome` says why a mail
  has, or lacks, a classification; `reason` holds only the
  classifier's reason.
- **Truncated is told apart from refused** in `ai_outcome` (#19a).
- **The tag and the move are two calls** (`set_tag`, then `move_to`),
  the port having no combined call. A failed `set_tag` skips the move.

### Dropped

- Rules before and after the classifier, `stats_hidden`, the
  "important" alert, the per-mail bus event: their own issues.

## Design

### `domain`

- `Mode { DryRun, Active }` (`domain/src/processing.rs`), codes
  `dry_run`, `active`. `Mode::applies(self, origin: ActionOrigin) -> bool`
  (the origin list is in the dry-run spec).
- `AiOutcome` (`domain/src/mail.rs` or a new `processing.rs`), stored
  codes: `classified`, `adopted`, `refused`, `truncated`,
  `over_budget`, `rejected`, `failed`, `not_asked`. `not_asked` is a
  mail the caller did not want classified (too old) and that carried no
  live tag.
- `PlannedAction`: the move `decide` chose, or none: codes `none`,
  `junk`, `archive`, `inbox`. Built from `Option<Move>`; a `Trash` or
  `Folder` move from `decide` is unreachable and is a bug
  (`debug_assert`, mapped to `none`).
- `ActionStatus`: `pending`, `applied`, `simulated`, `failed`.
- Audit (`domain/src/audit.rs`):
  - `Resource::Mail` (`mail`).
  - `AuditAction::Classified`, `Moved`, `Rescued` (`classified`,
    `moved`, `rescued`).
  - `Actor` gains `detail: Option<Details>`, `None` for the existing
    constructors. `Actor::claude(detail: ClassifierIdentity,
    served_model: Option<&str>)`: kind `claude`, no id, no label,
    detail `{engine, model, effort, served_model}`.
  - `ClassifierIdentity { engine: &'static str or a code enum
    (`api`, `claude_code`), model: String, effort: Option<String> }`,
    built by `app` from `ClassifierConfig` and passed down as a value.

### `ports`

- `MailProviderError` and `MailProvider` unchanged.
- `FetchedMail` gains `has_unsubscribe: bool`; the Gmail adapter sets
  it when a `List-Unsubscribe` header is present (Mailbot sends it to
  the classifier). The fake defaults it to `false`.
- New `mails.rs`, `MailRepository` (`#[async_trait]`,
  `RepositoryError`):
  - `exists(account, &ProviderMailId) -> bool`;
  - `insert(NewMail, audit: Option<AuditEntry>) -> Inserted`, with
    `Inserted { Stored(MailId), AlreadyKnown, AccountGone }`.
    `AlreadyKnown` on the `(account_id, provider_id)` conflict;
    `AccountGone` when the account does not exist or has `removing_at`
    set (checked in the same transaction). The audit entry is written
    only when the row is inserted; its `resource_id` is the new
    `MailId`, filled by the adapter (like `mails_refiled`).
  - `record_action(MailId, ActionResult, audit: Option<AuditEntry>)`,
    `ActionResult { status: ActionStatus, location: Location,
    provider_id: ProviderMailId, review: Option<Review> }` (`review`
    with `review_at = at` when set). Fails with `NotFound` if the row
    has gone (account removed meanwhile): the use case logs it and
    returns.
  - `NewMail`: `MailMeta` fields, `message_key`, `body` (cut by the
    use case to 50,000 characters on a character boundary), `source`
    (`inbox` or `junk`, from the location), the classification fields
    or none, `category: Option<Category>`, `ai_outcome`,
    `classified_at`, usage (`model` = served model, else the requested
    one; tokens; billing), `action: Option<PlannedAction>`,
    `action_status: Option<ActionStatus>`.
- `MailId(i64)` in `domain`.

### `sqlite`: migration `0009_process_mail`

- `mails` gains:
  - `ai_outcome TEXT CHECK (ai_outcome IN (…))`, NULL only for rows
    written before this migration (there are none in practice);
  - `action TEXT CHECK (action IN ('none', 'junk', 'archive',
    'inbox'))`;
  - `action_status TEXT CHECK (action_status IN ('pending', 'applied',
    'simulated', 'failed'))`;
  - `CHECK ((action IS NULL) = (action_status IS NULL))`.
  `ALTER TABLE … ADD COLUMN` accepts a `CHECK` on the new column; the
  table-level check needs a rebuild of `mails`, which the FTS triggers
  and the cascade make costly: the builder may enforce it in the
  repository instead and say so in the migration comment.
  An index on `action_status` for #18's `pending` query.
- `audit` is rebuilt (pattern of `0008`): `'mail'` in `resource`,
  `'classified'`, `'moved'`, `'rescued'` in `action`, and a new
  `actor_detail TEXT CHECK (actor_detail IS NULL OR
  json_valid(actor_detail))`.
- `MailRepository for Store`; `exists` and the insert conflict use the
  `UNIQUE (account_id, provider_id)` index.
- The known-senders query is unchanged: a stored mail counts once
  classified, whatever its action status.

### `application`: `ProcessMail`

```rust
pub struct MailToProcess {
    pub account: AccountId,
    pub provider: Arc<dyn MailProvider>,
    pub id: ProviderMailId,
    /// False for a mail older than the window #18 classifies.
    pub ask_classifier: bool,
}

pub enum Processed {
    AlreadyKnown,
    AccountGone,
    /// Not stored; #18 tries again later.
    Deferred(DeferReason),          // Paused { until }, Unavailable, Storage, FailedRetry
    Stored {
        mail: MailId,
        outcome: AiOutcome,
        action: Option<PlannedAction>,
        status: Option<ActionStatus>,
        /// The provider error that failed the action, for #18
        /// (`Reconnect` → `MarkForReconnect`).
        apply_error: Option<MailProviderError>,
    },
}

pub enum ProcessError { Provider(MailProviderError), Storage(RepositoryError) }
```

Steps:

1. `mails.exists` → `AlreadyKnown`.
2. `provider.fetch(id)`; an error is `ProcessError::Provider` (#18
   handles `Reconnect`, `NotFound`, `Unavailable`).
3. Read the live tags and the effective language.
4. **Adoption**: `fetched.tag`, trimmed, matched case-insensitively
   against the live tag keys. A match: category = that tag, outcome
   `adopted`, no classification, no action. No match (or no tag) and
   `!ask_classifier`: outcome `not_asked`, no category, no action.
5. **Classification** through `Deps.classifier` (the gate), key
   `(account, id)`:
   - `Ok(Classified)` → `MailFailures::clear`, outcome `classified`.
   - `Ok(NoAnswer { kind })` → `MailFailures::clear`, category
     `Unknown`, outcome `refused` or `truncated`, usage stored, no
     action.
   - `Err(Paused)`, `Err(Storage)`, `Err(Classifier(Unavailable))` →
     `Deferred`, nothing stored, not counted. `DeferReason::Unavailable`
     is the classifier's only; a provider error is a `ProcessError`.
   - `Err(OverBudget)` → stored without classification, outcome
     `over_budget`.
   - `Err(Classifier(Rejected))` → `MailFailures::clear`, stored
     without classification, outcome `rejected`, its usage if any.
   - `Err(Classifier(Failed))` → `MailFailures::record`: `Retry` →
     `Deferred(FailedRetry)`; `GiveUp` → stored, outcome `failed`.
6. **Decide** (classified only): `SenderStanding` for the sender with
   `exclude = None` (the mail is not stored yet); no sender → neither
   trusted nor known. `decide(DecisionInput { … }, &deps.spam_policy)`
   gives the planned action (`none` when it returns `None`: the tag is
   still applied). `dmarc_passed`, `locked` and the location come from
   the fetched `MailMeta`. Status: `pending` in active mode, `simulated`
   in dry-run, for `none` too (the tag write is the action).
   `action` and `action_status` are NULL for every mail that was not
   decided (adopted, `not_asked`, refused, truncated, without AI).
7. **Store** (`insert`): the row holds the fetched location and
   provider id (`source` from that location) until step 9 updates
   them. With providers whose ids change on a move (Outlook, IMAP), a
   crash between the move and step 9 leaves a stale id on a `pending`
   row: #18 resolves it through `message_key` when it resumes. Gmail
   ids do not change. Then, with the `classified` entry for a classified
   or refused mail: actor `Actor::claude`, resource `mail`, id the new
   mail id, label the subject, `account_id`, changes `[null, v]` for
   `category`, `priority`, `needs_reply`, `is_phishing`,
   `spam_confidence` (a refusal: `category` only, `"unknown"`).
   `AlreadyKnown` and `AccountGone` are returned as such (a concurrent
   sync or a removal won the race).
8. **Apply** (status `pending` only): `set_tag(id, Some(category))`;
   then, if the action is a move, `move_to(id, &location, &move)`. Both
   succeed → `applied`, new location from the move, new provider id;
   `Move::Inbox` from junk sets `review = rescued`. A failure →
   `failed`, or `pending` when it is transient (see "Retrying a
   transient failure"), location and id unchanged, error code logged
   (`warn`), returned in `apply_error`. `failed` also covers a tag written and a
   move that failed (our call): the tag matches the stored category, so
   the mailbox is only short of the move, and no status tracks the tag
   separately.
9. **Record** (`record_action`), with an entry only when applied and
   the location changed: actor `Actor::claude`, action `rescued` (with
   `review: [null, "rescued"]`) or `moved`, changes `location: [before,
   after]` as location codes plus `folder_path` when one is involved.
   No entry for `none` (the tag is not a tracked field: the category
   was already recorded).

Dry-run stores `simulated` and skips steps 8 and 9.

### Retrying a transient failure (#182)

Mailbot never retried a failed action: one 503 left a spam in the inbox
for good, and a move whose answer was lost was credited to the mailbox
in the audit. This is a deliberate deviation.

**Which errors.** After a failed `set_tag` or `move_to`:

| Error | Action |
| --- | --- |
| `Unavailable` | stays `pending`, one failure counted |
| `Reconnect` | stays `pending`, nothing counted: the account waits for its reconnection |
| `NotFound`, `Rejected`, `Failed` | `failed` |

**A move whose answer was lost.** After a `move_to` that ended in
`Unavailable` without a `retry_at`, or in `Failed` (an unreadable 2xx),
the mail may have moved. It is located at once (`locate`, by id then by
key). At the target: `applied`, with its `moved` or `rescued` entry, as
if the answer had come. Anywhere else, or when the lookup fails too: the
table above; when the lookup itself carries a `retry_at` or a
`Reconnect`, that error replaces the move's. With a `retry_at` nothing is asked: the service said to
wait, and the retry reads the mail first anyway.

**Limit.** The sixth failure marks the action `failed` (warn
`action_gave_up`, no audit entry): the mail stays where it is. The
waits between tries are 5 min, 30 min, 2 h, 6 h and 24 h, about 32 h in
all, so an outage of a day is survived. A next try is never earlier than
the error's `retry_at`.

**Storage.** Migration `0023` adds `action_attempts` (failures so far)
and `action_retry_at` (not before) to `mails`. `defer_action` writes
both and leaves the row `pending`, its location and `touched_at` alone;
`pending(account, now)` leaves out the rows that are not due;
`record_action` clears `action_retry_at`. A restart keeps the wait.

**The retry** is `ResumePendingAction` (sync-loop spec): it reads the
mail before any write, so a mail already at the target is not moved
again (`applied`, with its entry, whatever the user changed on it
since), and a mail the user moved, trashed or locked is not moved at all
(`failed`). The wait makes two more cases likely:

- the user relabelled the mail with another live tag: neither tagged nor
  moved, `failed`, warn `pending_relabelled`;
- the user deleted the tag without refiling its mails: the same, warn
  `pending_untagged`. Refiled mails get the new tag, and the move.
  `PendingMail.category` is then `None`; such a row used to fail the
  `pending` query, and with it every pass of the account.

The stored location changes only with a move of ours. One made by the
user is left to reconciliation, which audits it as the mailbox's.

A read that fails counts too, whatever its error but
`Reconnect`: a mail that cannot be read must not stay `pending` forever.

**Dry-run turned on meanwhile.** `simulated`, no write. When a try
already failed, the mail is read first: at the target, the move was done
before the switch and is recorded `applied` with its entry.

**The pass.** `Reconnect`, and `Unavailable` with a `retry_at`, end the
account's pass, as for a read. `Unavailable` without one does not: one
stuck mail must not hold back the others. The mail counts as failed in
the pass report (`mails_failed`), the pass that gives it up included.

**Reads that leave `pending` rows out** (reconciliation, inventory,
label check, prune) are unchanged: the retry owns the row. The stored
location and read state of such a mail may lag until the retry settles
it, then reconciliation catches up.

**Rows already `failed`** are left alone: their cause was not stored, so
a 503 cannot be told from a refusal or from the user's own move.

**Accepted limit.** An action never moves a mail twice, but for one
case: the answer is lost, the lookup fails too, and the user puts the
mail back before the retry. Nothing tells it from a mail that never
moved, and it is moved again. The alternative, giving up whenever the
outcome is unknown, would drop the move at each outage that also fails
the lookup: the case this section is for. The user chose to retry.

`Deps` gains `mails: Arc<dyn MailRepository>`, `default_mode: Mode` (from
`Config::dry_run`; the mode in effect is read per mail through
`EffectiveMode`, stored mode first), `spam_policy: SpamPolicy` (its
`archive` replaces `archive_tags`, builder's choice), `classifier_identity:
ClassifierIdentity`, `mail_failures: Arc<MailFailures<(AccountId,
ProviderMailId)>>`.

### `http`

No route. The audit DTOs gain the new codes and `actor.detail`
(an object or null); `api/openapi.json` and the client's generated
code are regenerated in the same commit.

### `app`

Builds `ClassifierIdentity` from `ClassifierConfig`, `Mode` from
`dry_run`, the `SpamPolicy` already parsed, and the repository from
`Store`. The startup log already prints the mode.

### Logs

Codes and ids only: never a subject, a sender, a body or a summary.

## Tests

No network, no real provider: `FakeMailProvider`, `ScriptedClassifier`
through a gate built with `idle_gate()` or a real `ClassifierGate`
over the in-memory spend, `InMemoryMails` (new: records inserts,
actions and audit entries, can fail the next call, can report
`AlreadyKnown` and `AccountGone`), `InMemoryKnownSenders`,
`InMemoryTrustedSenders`, `InMemoryTags`.

- `decide` (domain), the Mailbot cases no test pins yet: threshold
  `>=` at 90 and 89; phishing under the threshold stays; spam above the
  threshold in an archive category goes to junk; a known sender is
  spared junk but still archived; protection off.
- `ProcessMail`, one test per branch: already known (no fetch);
  adoption (case-insensitive, old mail, no classifier call, no
  provider write, no audit); dead label ignored and classified;
  `not_asked`; classified → tag + move applied, two entries, location
  updated; locked → tag only; junk + trusted + DMARC → rescued with
  `review`; refusal and truncation → `unknown`, no provider write, one
  entry; each gate error of #21's table (deferred, `over_budget`,
  `rejected`, third `Failed`); dry-run → `simulated`, no provider
  write, one entry, location unchanged; `set_tag` failure skips the
  move and returns the error; `move_to` failure; `Reconnect` returned
  in `apply_error`; `AccountGone` and `AlreadyKnown` on insert; body
  cut at 50,000 characters without splitting a multibyte one; sender
  standing called with `exclude = None`.
- SQLite: migration over a database holding audit rows of every
  earlier code (kept); insert and its entry in one transaction (an
  entry failure rolls the mail back); `AlreadyKnown`; `AccountGone`
  for a removing account; `record_action` and its entry; the
  `actor_detail` round trip; `q` search over a `classified` entry
  holding booleans (`json_tree` reads them as `1`/`0`).
- Gmail: `has_unsubscribe` from a recorded, invented response.

## Documentation

README: the sort pipeline in a few lines (adoption, classification,
decision, dry-run by default). Doc comments of the new public types.
The audit spec's list of codes gets a line pointing here.

## Left to #23

- The mode stored in `settings` (with `DRY_RUN` as the starting
  value), `GET`/`PUT /api/v1/settings/mode` with a server-side
  confirmation when switching to active, the `setting` audit entry,
  `settings_changed`.
- The closed list of origins applied even in dry-run, in `domain`.
  Mailbot's code (not its issue text) is the reference: rules, the
  confirmed-spam purge, muted threads, rescue, trust, confirm spam,
  clear phishing and the manual label sync apply in dry-run; lock
  mirroring and the 90-day check's label writes do not. Proposed
  change: a manual category change writes the label in dry-run too
  (Mailbot skipped it).

## Left to #18

Listing and choosing the mails, the "recent" window
(`ask_classifier`), concurrency, retrying `Deferred` mails, resuming
`pending` actions after a crash, `MarkForReconnect` on `Reconnect`,
reconciliation and the `mailbox` actor, lock mirroring,
`accounts.last_error`.

## Left to the builder

- Module and file names; whether `PlannedAction` and `ActionStatus`
  live in `mail.rs` or a new module.
- Whether `ClassifierIdentity.engine` is a code enum or a string.
- Whether the `mails` table-level check is in SQL (rebuild) or in the
  repository.
