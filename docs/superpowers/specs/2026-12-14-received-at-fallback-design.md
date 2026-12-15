# A plausible reception date for every mail

Issue #133 (roadmap #60, phase #4). Amends
`2026-12-08-gmail-adapter-design.md` ("date from `internalDate`").

## Intent

Gmail sometimes returns `internalDate` `"0"` for a message (seen in the
manual test #132, on a junk mail). The adapter accepts it and the mail is
stored with `received_at` 1970-01-01T00:00:00Z. Every date window then
misses it:

- the ask window (`process_mail.rs:134`) stores it `NotAsked`: a likely
  spam is never classified;
- `label_rows` excludes it from the label check;
- `domain::absence` can never conclude it moved, so incremental
  reconcile never marks it gone;
- only the daily inventory still reaches it.

A missing or unparsable `internalDate` is worse today: the fetch fails
with `gmail_response_unreadable`, the mail is not stored, the pass is not
clean, and the same mail fails again on every pass.

Stored rows are never corrected: the insert is `ON CONFLICT DO NOTHING`,
`MailUpdate` has no date, and a known mail is not fetched again. A bad
date stays forever.

Mailbot behaves the same (`app/providers/gmail.py:173`, no fallback, no
test), so this is a deliberate deviation, not a regression fix. Mailbot
also took a future date as "recent" (classified and alerted); this
design does not.

## Goals

- Every fetched mail gets a plausible `received_at`; none is refused
  for its date.
- A missing, zero, unparsable, too old or future `internalDate` falls
  back to the `Date` header, then to the time the mail was first seen.
- Rows already stored with an implausible date are corrected by the
  daily inventory.
- The rule lives in `domain`, so the IMAP adapter (`INTERNALDATE` versus
  `Date`) reuses it.

## Non-goals

- No schema migration and no one-shot data migration.
- No change to the listing windows: `messages.list` still filters with
  `after:` on Gmail's side.
- No reclassification triggered by the repair itself.

## Anti-goals

- Refusing the mail: it would fail on every pass and keep the sync from
  advancing `set_days`.
- Clamping a future date to "now" silently while keeping the bad source:
  a future date is discarded like any other implausible one.
- Logging a mail id or a header value.

## Approaches

For the stored rows (the open question; the fallback chain itself was
settled directly):

- **A. Repair in the daily inventory (chosen).** The inventory already
  walks every row without a date filter. A row whose date is below the
  floor is fetched again and its date rewritten. Generic: it also
  catches any future bug of the same kind. Costs one fetch per bad row,
  which is rare.
- B. A migration deleting rows below the floor so the sync stores them
  again. Loses their history (tags, review), and nothing guarantees an
  `after:` listing reaches them again.
- C. Nothing, with a manual fix documented. Acceptable only if the rows
  exist only in a test database.

The user chose A.

## Design

Amended by `2026-12-15-received-at-followups-design.md`: the `Date`
header is no longer a source (#151), and stored dates beyond the
ceiling are repaired (#152).

### `domain`: the plausibility rule

In `domain/src/mail.rs` (or a small `received.rs` next to it):

- `pub const RECEIVED_FLOOR`: 2000-01-01T00:00:00Z.
- `pub const RECEIVED_FUTURE_MARGIN`: one day, for clock skew between
  servers.
- `pub fn is_plausible_received(at: DateTime<Utc>, now: DateTime<Utc>) -> bool`:
  `RECEIVED_FLOOR <= at && at <= now + RECEIVED_FUTURE_MARGIN`.
- `pub enum ReceivedSource { Provider, DateHeader, FirstSeen }`.
- `pub fn received_at(provider: Option<DateTime<Utc>>, header: Option<DateTime<Utc>>, now: DateTime<Utc>) -> (DateTime<Utc>, ReceivedSource)`:
  the first plausible candidate in that order, else `(now, FirstSeen)`.

Pure: `now` is a parameter, no clock. `chrono` is already a `domain`
dependency through `MailMeta`.

### `adapters/gmail`: the two sources

In `message::parse`:

- `internalDate` is read as before but yields `Option`: missing, not a
  string, not an `i64` or out of range for `from_timestamp_millis` gives
  `None` instead of `unreadable()`. `"0"` parses to 1970 and is then
  rejected by the plausibility rule.
- The `Date` header of the top-level payload (first match, ignoring
  case, through the existing `header` helper) is parsed with
  `DateTime::parse_from_rfc2822` and converted to UTC; a parse error
  gives `None`. No new crate.
- `parse` receives `now` (from the provider's `core.now()`, the
  connector's injected `Clock`) and calls `domain::received_at`.
- When the source is not `Provider`, it logs at `info` the code
  `received_at_fallback` with the account id and the source
  (`date_header` or `first_seen`). No mail id, no header value.

### `application`: the inventory repair

In `sync/inventory.rs`, in the row loop, for a row that the inventory
matched to a mailbox entry, that is not gone, and whose stored
`received_at` is below `received_floor()` (a stored future date is not a
trigger: the repair would be refused by the floor guard every time):

1. `provider.fetch` with the provider id of the matched mailbox entry,
   not the stored one: a row matched by message key may carry a stale
   id that the same pass's `Update` replaces;
2. if the fetched `meta.received_at` differs from the stored one, write
   it through a new repository method (see below), and count it in a
   new `InventoryCounts::dates_repaired`;
3. a fetch error is logged at `warn` with the code
   `received_at_repair_failed`, the account id and the error code, and
   the row is skipped: the next inventory tries again. It does not mark
   the inventory failed, and it does not change the row's other steps
   (update, prune) in that pass. On `Unavailable` or `Reconnect` the
   provider fails every fetch: no further repair fetch runs in that
   pass (reconcile and prune of the other rows continue, the pass
   outcome is unchanged, the regular sync handles the account), and the
   warning is logged once;
4. each repair fetch holds one sync slot, as the label check does.

The repair runs after the row's reconcile step, whatever that step
did (`Nothing`, `Locate`, an `Update` written or refused by the
`reconcile_from` guard). A pruned row always had `gone_since`, so the
`is_gone` guard already excludes it.

The re-fetch goes through `message::parse`, so it logs
`received_at_fallback` again when it falls back; that is acceptable (one
`info` line per repaired row, rare).

The repaired date comes from the same chain, so a mail with neither
source gets the repair's time as "first seen". Once repaired, the row is
inside `label_rows`' window again, so the label check reaches it as it
reaches any recent mail. This is intended (call of the main session): a
mail stored in 1970 was never classified, and it is most likely the
spam the label check should sort. A really old mail with no usable
source ending among recent mails is the accepted cost.

### `ports` and `adapters/sqlite`

- `MailRepository` gains
  `repair_received_at(mail: MailId, received_at: DateTime<Utc>, floor: DateTime<Utc>) -> Result<bool, RepositoryError>`:
  `UPDATE mails SET received_at = ? WHERE id = ? AND received_at < ?`
  (the floor), returning whether a row changed. The guard keeps it
  idempotent and harmless if the row was corrected meanwhile. The
  stored format stays `to_db` (milliseconds, `Z`).
- `MailUpdate` is not extended: the date is not part of reconciliation.
- No migration: the column and its indexes are unchanged.

The repair only rewrites rows below the floor; a stored future date
(not produced by Gmail so far) is left alone. Whether to repair those
too is left for later if one is ever seen.

## Tests

Invented data only. Expected behavior comes from this spec (Mailbot has
no test for it).

- `domain`: each candidate order (provider plausible wins; provider at
  1970 with a plausible header gives the header; both implausible give
  `now` and `FirstSeen`); the floor itself is plausible, one millisecond
  before is not; `now + margin` is plausible, one millisecond after is
  not.
- `gmail` (`tests/read.rs`, `fetch_edited` on `message_plain.json`):
  `internalDate` `"0"` with no `Date` header gives `now`; `"0"` with a
  valid `Date` gives that date in UTC; `"0"` with an invalid `Date`
  gives `now`; `internalDate` missing, non-numeric (`"abc"`) or a JSON number gives the
  `Date`; a padded `Date` value is read; a `Date` in the
  future gives `now`; a valid `internalDate` wins over a different
  `Date`; the fallback log carries the source and no mail id. The
  fixtures' `internalDate` (2026-01-01T12:00Z) is twelve hours after the
  test clock (2026-01-01T00:00Z), inside the margin: existing tests keep
  passing.
- `application` (inventory): a matched 1970 row is fetched and its date
  rewritten; a row with a plausible date is not fetched; a gone or
  unmatched 1970 row is not fetched; a matched row stored in the future is
  not fetched; a failed fetch logs and leaves the row and the rest of
  the pass untouched; an `Unavailable` fetch stops the repairs (one
  fetch for two 1970 rows, other rows still reconciled, one warning);
  the repair runs after an `Update` that is written and after one
  refused by the `reconcile_from` guard.
- `sqlite`: `repair_received_at` rewrites a row below the floor and
  returns `true`; leaves a row at or above the floor and returns
  `false`.

## Documentation

- This spec; a line in `2026-12-08-gmail-adapter-design.md` under
  "Kept from Mailbot" / "Changed from Mailbot" pointing here.
- The new log codes, where log codes are documented.

## Left to the builder

- Whether the rule sits in `mail.rs` or its own module.
- How `now` reaches `message::parse` (argument or a small context).
- The exact counter and log field names, within the codes above.
