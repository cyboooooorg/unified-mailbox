# Audit log

Issue: #26. Related: #11 (SQLite adapter, the `audit` table), #12
(configuration, `AUDIT_RETENTION_DAYS`), #13 (devices and pairing), #24
(trusted senders), #25 (tags), #62 (internationalization), and the
later writers of mail entries: #18 (sync), #22 (process a mail), #44
(rules), #19 (its Claude API adapter part).

## Intent

Record who changed what: which device, the system, and later Claude, a
rule or the mailbox itself. The table exists since #11 but nothing
writes or reads it. This step adds the mechanism that writes an entry
in the same transaction as the change it records, wires it into every
write that exists today, and adds the paged, filtered list, and the
daily clean-up after `AUDIT_RETENTION_DAYS`.

There are no mails, rules or accounts yet. The issues that add them
write their own entries with this mechanism. There is no client screen
yet (#77 first).

## Mailbot's behavior (reference)

From `app/audit.py`, `app/db.py:64-86,602-667,781-946,1913-1936,
2278-2288`, `app/main.py:140-149,470-487`, `app/worker.py:1766-1790`
and `tests/test_audit*.py`:

- One `audit` table, every write through `Database.audit()`, inside
  the caller's transaction. An actor (`user`, `rule`, `claude`,
  `mailbox`, `system`) travels in a context variable; with none, a
  warning and a `system` "non attribué" actor (tests set `STRICT`,
  which raises and rolls the write back).
- One row per real change, `changes` = `{field: [before, after]}` with
  only the fields that changed. A create writes `[None, value]`. No row
  when nothing changed (`tests/test_audit_api.py:136-171,185-214`).
- Labels frozen at write time (`actor_label`, `resource_label`), so a
  renamed or deleted rule or tag stays readable.
- Tags: "créée", "modifiée" (only when a field differs), "supprimée"
  (only when it existed). Trusted patterns: "ajouté", "retiré", only
  when a row was inserted or deleted, no `changes`.
- Secrets masked (`scrub`), mail bodies never stored. No row for what
  dry-run did not really apply, and no row for a failed action.
- `GET /api/audit`: equality filters, `since`/`until`, `q` as a
  case-insensitive literal substring over a precomputed `search`
  column, `page`/`per_page` (1..500, 50), newest first, with `total`
  and `pages`. `GET /api/audit/options` lists the filter values.
- Retention: `audit_retention_days` (1..3650, 30), clamped to at least
  1. A daily task, once per 24 h through a stored date, caught up at
  startup. The purge deletes `at < now - days` and writes a
  "nettoyage" row in the same transaction, even when it deleted
  nothing.
- A restore carries the current journal over to the restored database.
- No export, no undo from the journal.

## Approaches

- **A. The entry is written in the same transaction as the change**
  (chosen). Each repository write method takes the audit entry, and
  the SQLite adapter inserts it in the transaction that writes the
  change. A change never exists without its entry, as in Mailbot.
  Cost: the write methods of the ports change signature.
- **B. A separate `AuditLog` port called after the write.** Simpler
  signatures, but two commits: a crash in between leaves a change with
  no entry, and an audit failure after a successful write has no good
  answer for the client.
- **C. An event-bus subscriber that writes the entries.** Rejected: the
  bus drops events (`Lagged`, no subscriber) and keeps nothing.

## Decisions

### Kept from Mailbot

- One entry per real change, `changes` holding only the fields that
  changed, `[null, value]` on creation; no entry when nothing changed.
- Labels frozen at write time.
- The purge writes its own entry, in the same transaction, even when
  it deleted nothing.
- `AUDIT_RETENTION_DAYS`: 1..3650, default 30.
- No secret (token, pairing code, their hashes) and no mail body in an
  entry. No entry for a failed write: it rolls back with the change.
- Newest first, literal substring search, `limit` 1..500, default 50.

### Changed from Mailbot

- **Codes instead of French labels** (#62). The client translates
  them. Actor, resource and action codes are closed lists, checked in
  SQL (see Design).
- **`note` becomes `details`**, a JSON object of structured values
  (`{"move_to": "work", "mails_refiled": 12}`). The server writes no
  user-facing text.
- **The actor of an API call is the device** (`device`, its id, its
  name). There is one person and several devices, so `user` leaves the
  list. The CLI and the background tasks are `system`.
- **The actor is an explicit argument** of every use case that writes,
  not an ambient context: a write without an actor does not compile,
  which replaces `STRICT` and the "non attribué" fallback.
- **`mailbox` joins the actor list now**: the table is rebuilt anyway,
  and #18 needs it.
- **Retention is checked at startup**: out of bounds fails startup
  instead of being clamped (#12's rule for every variable). It is a
  configuration variable only, not a setting edited in the client.
- **The purge runs at startup and then every 24 h**, without a stored
  date. A restart therefore writes one more `purged` entry; it removes
  the clock-moved-back and unreadable-date cases.
- **Cursor pagination**: `before` (an entry id) and `limit`, answered
  with `next_before`. Rows that arrive while the client reads do not
  shift the pages. No `total` and no page count.
- **No `search` column.** `q` searches the labels, the resource id,
  `changes` and `details` with `LIKE`. The log holds 30 days by
  default; a scan is cheap.
- **Updating a tag with identical values writes nothing and publishes
  nothing**, and answers 200 with the tag. Today `UpdateTag` rewrites
  the row and publishes `tags_changed`; this changes #25's behavior,
  not its contract.

### Left to later issues

- **Mail entries** (`mail` resource, Claude, rule and mailbox actors,
  the tracked mail fields and their action codes, the per-mail
  history): #22, #18, #44. Each adds its codes to the `CHECK` lists
  with its own migration. Mailbot's tracked fields and action
  priority (`app/db.py:630-667`) are the reference. Mail entries and
  the Claude actor's detail are specified in
  `2026-12-08-process-mail-design.md`.
- **The Claude actor's detail** (model requested and served, effort,
  engine): #19 or #22, with an `actor_detail` JSON column added by
  `ALTER TABLE`.
- **Account entries** (added, reconnected, removed): the issue that
  adds accounts (#17).
- **Dry-run**: Mailbot writes no entry for an action dry-run did not
  apply. #22 keeps that rule.
- **Carrying the journal over a restore**: the issue that adds backups.

### Dropped

- `GET /api/audit/options`: the client has the code lists from the
  contract; devices, and later rules and accounts, have their own
  routes.
- The `user` actor.
- Export: Mailbot had none, and none is planned.

## Design

### Domain (`domain/src/audit.rs`)

- `ActorKind`: `Device`, `System`, `Claude`, `Rule`, `Mailbox`, with
  stable codes `device`, `system`, `claude`, `rule`, `mailbox`.
- `Actor { kind, id: Option<String>, label: Option<String> }`, built by
  constructors:
  - `Actor::device(DeviceId, name)`: id is the device id, label its
    name;
  - `Actor::system(SystemTask)`: id is the task code, no label.
    `SystemTask`: `Cli` (`cli`), `AuditRetention` (`audit_retention`).
- `Resource`: `Tag`, `TrustedSender`, `Device`, `PairingCode`,
  `Setting`, `Audit`, codes `tag`, `trusted_sender`, `device`,
  `pairing_code`, `setting`, `audit`.
- `AuditAction`: `Created`, `Updated`, `Deleted`, `Added`, `Removed`,
  `Paired`, `Revoked`, `Purged`, codes as their snake_case names.
- `AuditValue`: `Null`, `Bool`, `Int(i64)`, `Text(String)`. The
  domain derives no `serde` (its own rule): the adapters and `http`
  convert values to JSON.
- `Changes`: an ordered list of `(field, before, after)` of
  `AuditValue`, with `Changes::diff(fields)` that keeps only the
  triples that differ, and `is_empty()`. `Details`: an ordered list of
  `(key, AuditValue)`.
- `AuditEntry { at, actor, resource, resource_id: Option<String>,
  resource_label: Option<String>, account_id: Option<AccountId>,
  action, changes: Option<Changes>, details: Option<Details> }`. The use
  case sets `at` from `clock.now()`; the adapter has no clock and
  writes it as is. A write method that already takes an `at` uses the
  same value for the row and the entry.
- `AuditRecord`: an `AuditEntry` read back, with `id: i64` and `at`.

### What each write records

| Write | Actor | Resource, id, label | Action | `changes` | `details` |
| --- | --- | --- | --- | --- | --- |
| `CreateTag` | caller | `tag`, key, name | `created` | name, description, color: `[null, v]` | none |
| `UpdateTag` | caller | `tag`, key, new name | `updated` | the fields that differ | none |
| `DeleteTag` | caller | `tag`, key, name | `deleted` | none | `move_to` (key or null), `mails_refiled` |
| `AddTrustedSender` | caller | `trusted_sender`, pattern, pattern | `added` | none | none |
| `RemoveTrustedSender` | caller | `trusted_sender`, stored text, same | `removed` | none | none |
| `CreatePairingCode` | caller, or `system`/`cli` | `pairing_code`, none, none | `created` | none | `expires_at` |
| `PairDevice` | the new device | `device`, its id, its name | `paired` | none | none |
| `RevokeDevice` | caller | `device`, its id, its name | `revoked` | none | none |
| `SetLanguage` | caller | `setting`, `language`, none | `updated` | `language: [old or null, new]` | none |
| `PurgeAudit` | `system`/`audit_retention` | `audit`, none, none | `purged` | none | `deleted`, `retention_days` |

- A tag's name and description are stored as they are: `null` for a
  default tag never renamed (the client shows its translated name from
  the key).
- `RemoveTrustedSender`'s fallback for a stored row that no longer
  parses records it too.
- `mails_refiled` is the number of mails the delete changed, known only
  inside its transaction: the adapter fills it.
- Nothing is written when the use case refuses (404, 409, 422) or when
  the write changes nothing (`TagDeleted::NotFound`, a revoke of an
  already revoked device, the same language again, an identical tag
  update).
- `SeedTags` and `RecoverJobs` write no entry: they restore a starting
  state, they do not record a choice.

### Ports

- The write methods take the entry: `TagRepository::insert`, `update`,
  `delete`; `TrustedSenderRepository::insert`, `delete`;
  `DeviceRepository::insert_pairing_code`, `redeem_pairing_code` (the
  adapter fills the new device's id), `revoke`;
  `SettingsRepository::set_language`. The rule is one transaction for
  the change and its entry, and an entry only when the write changed a
  row.
- **The "before" values and the no-op are decided inside the write
  transaction**, not from an earlier read (author's call): a
  concurrent write between a read and the update would give a wrong
  `changes` or a wrong "nothing changed". `TagRepository::update` and
  `SettingsRepository::set_language` read the stored row in their
  transaction, compute `Changes::diff`, and write nothing (row nor
  entry) when it is empty. `update` returns `Updated | Unchanged |
  NotFound` instead of `bool`; `set_language` returns
  whether it changed. The use case passes the entry without `changes`;
  the adapter fills them. The use case still reads first to validate
  (404, name taken), as today.
- **What the adapter completes** (author's call): the use case builds
  the whole entry except what only the transaction knows: `changes` of
  an update, `mails_refiled` of a tag delete, and the new device's id
  (actor id and resource id) when a pairing code is redeemed, and the
  revoked device's name (`resource_label`, read by the revoking
  `UPDATE ... RETURNING name`), and the deleted tag's name
  (`resource_label`, read by `DELETE ... RETURNING name`, so a rename
  between the use case's read and the transaction cannot mislabel the
  entry). The new device's name, an input of
  `PairDevice`, is in the entry the use case builds.
- `AuditLog` (`ports/src/audit.rs`):
  - `list(&AuditQuery) -> Result<AuditPage, RepositoryError>`;
  - `purge_before(cutoff, retention_days, &Actor, at) -> Result<u64,
    RepositoryError>`: deletes and writes the `purged` entry in one
    transaction.
- `AuditQuery { actor: Option<ActorKind>, actor_id, resource:
  Option<Resource>, resource_id, action: Option<AuditAction>,
  account_id, since, until, q, before: Option<i64>, limit: u16 }`.
  `AuditPage { items: Vec<AuditRecord>, next_before: Option<i64> }`.
- `Deps` gains `audit: Arc<dyn AuditLog>` and `audit_retention_days`
  (a value).

### SQLite

- Migration `0006_audit_codes.sql` rebuilds `audit` (create the new
  table, copy, drop, rename; rows written before cannot exist, but the
  copy keeps the migration safe):
  - `id`, `at`, `actor` `CHECK IN ('device', 'system', 'claude',
    'rule', 'mailbox')`, `actor_id`, `actor_label`;
  - `resource` `CHECK IN` the resource codes, `resource_id`,
    `resource_label`, `account_id` (still no foreign key);
  - `action` `CHECK IN` the action codes;
  - `changes` and `details`, JSON text or NULL (`json_valid`);
  - the four indexes of 0001.
  The copy maps `note` to NULL `details` and an old `user` actor to
  `device` (builder's call if a copy is judged unnecessary).
- **The lists hold only the codes something writes** (author's call):
  `mail` and `account`, accepted by 0001 as free text, are not in them.
  SQLite cannot alter a `CHECK`, so each later issue that adds codes
  rebuilds the table the same way; the table holds 30 days by default,
  so the rebuild is cheap. The `schema_tests.rs` cases that insert
  `mail` or `account` rows move to the new codes; the `account_id`
  column keeps a test with an accepted resource.
- Every write method writes its entry with the same connection inside
  its transaction; the trusted-sender `insert` and `delete` gain one.
- `list`: the filters as `=` on their columns, `at >= since`,
  `at <= until` (inclusive, like Mailbot), `id < before`, `ORDER BY id
  DESC` (ids grow with time; `at` is not unique), `LIMIT limit + 1` to
  know whether `next_before` is set. `q`, trimmed, empty ignored,
  matches `actor_label`, `resource_id`, `resource_label`, and the
  values of `changes` and `details`, not their keys or JSON syntax
  (author's call: `q=name` must not match every tag entry). Values are
  read with `json_tree` (`EXISTS (SELECT 1 FROM json_tree(changes)
  WHERE atom LIKE ?)`), so escapes in the stored text do not matter.
  Every match uses `LIKE ... ESCAPE '\'`, with `%`, `_` and `\` of `q`
  escaped. `LIKE` folds ASCII case only: `é` does not match `É`
  (accepted).
- `schema_tests.rs` moves to the new codes.

### Use cases (`application/src/audit/`)

- Every use case listed in the table above takes an `&Actor` (or builds
  the `system` one itself, for `PurgeAudit`).
- `UpdateTag` and `SetLanguage` publish their event only when the
  repository reports a change; `Unchanged` returns the stored tag with
  200, without an event.
- `ListAudit::execute(AuditQuery) -> AuditPage`.
- `PurgeAudit::execute()`: cutoff = `clock.now() -
  audit_retention_days`, calls `purge_before`, returns the count.

### HTTP (`http/src/audit.rs`)

```text
GET /api/v1/audit
    ?actor=&actor_id=&resource=&resource_id=&action=&account_id=
    &since=&until=&q=&before=&limit=
    200 {items: [AuditEntryDto], next_before: integer|null}
    422 invalid_request (unknown code, bad date, limit out of 1..500,
        q over 200 characters once trimmed: AUDIT_QUERY_MAX_CHARS)

AuditEntryDto {
  id, at,
  actor: {kind: "device"|"system"|"claude"|"rule"|"mailbox",
          id: string|null, label: string|null},
  resource: {kind: <resource code>, id: string|null, label: string|null},
  account_id: integer|null,
  action: <action code>,
  changes: {<field>: [any, any]} | null,
  details: object | null
}
```

- Codes are string enums in the contract, so the client generates
  them.
- `CurrentDevice` carries the device's id and name
  (`AuthenticateDevice` returns both), and the write handlers pass
  `Actor::device` to their use case.
- No SSE event for the audit log.

### App

- `config.rs` reads `AUDIT_RETENTION_DAYS` (1..3650, default 30), adds
  it to `KNOWN_VARIABLES`, passes the value to `Deps`.
- `serve()` awaits `PurgeAudit` after `RecoverJobs`, before serving,
  then spawns a task that runs it every 24 h (`interval_at(now + 24
  h)`, `MissedTickBehavior::Delay`), aborted on shutdown. A failure,
  at startup as on a tick, is logged (`warn`) and retried at the next
  tick; it never stops the server (author's call: unlike
  `RecoverJobs`, serving does not depend on it).
- `pair-code` (CLI) passes `Actor::system(SystemTask::Cli)`.

### Documentation

README: the Configuration table (`AUDIT_RETENTION_DAYS`), the API
section (`GET /api/v1/audit`, the codes); `.env.example`; the SQLite
adapter README (audit implemented); the tags spec (#25) gets a line on
the identical-update change.

## Tests

- **Domain.** `Changes::diff` keeps only differing fields and is empty
  when nothing differs; the code of every actor, resource and action.
- **SQLite.** The migration's `CHECK` lists refuse an unknown code and
  `user`; each write method writes its entry in the same transaction
  (a failing entry rolls the change back, for example through a code
  the `CHECK` refuses, or a forced failure) and writes none when it
  changes nothing; the tag delete's `mails_refiled`; `list` filters,
  each alone and combined, `since`/`until` inclusive, newest first,
  the cursor across three pages with no duplicate and no gap, the
  extra row (a full last page has no `next_before`), `q`
  case-insensitive and literal (`50%`, `a_b`, a backslash), on values
  and not on keys; `purge_before` deletes only older
  rows, keeps the boundary row, and writes its entry when it deleted
  nothing.
- **Use cases.** One test per row of the table: the entry's actor,
  resource, action, `changes` and `details`; no entry on each refusal
  and each no-op; the identical tag update publishes nothing; no
  token, code or hash in any entry (the pairing code and the paired
  device's entries checked field by field).
- **Config and startup.** `AUDIT_RETENTION_DAYS` default, bounds, `0`
  and `3651` failing startup; the purge runs at startup.
- **HTTP.** The query parameters, 422 on each bad one, the DTO shape,
  `next_before`, auth; a tag create through the API records the
  calling device's id and name.

## Non-goals

- A client screen (#77 first).
- Mail, rule, Claude, mailbox and account entries (see "Left to later
  issues").
- Export, undo from the journal, an SSE event for new entries.

## Anti-goals

- A change committed without its entry, or an entry for a change that
  rolled back.
- A token, a pairing code, a hash of either, or a mail body in an
  entry.
- User-facing text written by the server.
