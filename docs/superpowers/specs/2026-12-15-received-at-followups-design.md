# Reception date follow-ups: no sender date, future dates repaired

Issues #151 and #152 (roadmap #60, phase #4). Amends
`2026-12-14-received-at-fallback-design.md` (#133).

## Intent

The #133 fix gives every fetched mail a plausible `received_at` through
the chain provider date, then `Date` header, then first seen, and the
daily inventory repairs stored rows dated before 2000-01-01. Two gaps
remain:

- **#151.** The `Date` header is written by the sender. When Gmail's
  `internalDate` is 0 or missing and the header claims a plausible old
  date (2015), the mail is stored in 2015: outside the ask window and
  the label check, and above the repair floor, so never sorted and never
  repaired. Mail content is untrusted data (CLAUDE.md); a date chosen by
  the sender must not decide whether a mail is sorted.
- **#152.** A stored date in the future (beyond now plus the margin) is
  never repaired, the repair-failure log carries the provider error's
  `detail` with no written rule on what it may contain, and three
  branches of the repair loop have no test.

Manual test of #133 on 2026-12-15 (comment on #133): the repair and the
label check work on a real account; nothing found there changes this
design.

## Goals

- The reception date never comes from the mail itself: provider date
  if plausible, else the time the mail was first seen.
- The inventory repairs a stored date that is implausible on either
  side: below the floor or beyond now plus the margin.
- `MailProviderError::detail` is documented as a machine code that never
  holds mail content.
- The repair loop's untested branches get tests.

## Non-goals

- No schema or data migration.
- No reclassification triggered by the repair itself (unchanged).
- No IMAP work: when #28 lands, IMAP's `INTERNALDATE` plays the
  provider role in the same rule.

## Anti-goals

- Keeping the header behind a bound (a fixed age or the account's
  window): more wiring for a rare case, and the sender still chooses the
  date inside the bound.
- Logging a mail id, a header value or any mail content.

## Approaches (#151)

1. **Drop the header from the chain (chosen by the user).** Provider
   date, else first seen. Simplest, and no sender data decides the date.
   Cost: a legitimate mail with `internalDate` 0 takes its first-seen
   time, looks recent and goes through Claude; that is already the
   accepted cost of first seen in #133.
2. Bound the header to N days or to the ask window. The adapter does not
   know the window; passing it or lifting the source into `application`
   is more wiring for a rare case.
3. Change nothing and close #151: the case needs a Gmail bug.

For #152 there was one sensible way: reuse the domain rule
`is_plausible_received` for stored rows, so the stored-row rule and the
fetch rule are the same rule.

## Design

### `domain` (`received.rs`)

- `received_at(provider: Option<DateTime<Utc>>, now: DateTime<Utc>) -> (DateTime<Utc>, ReceivedSource)`:
  the provider date if plausible, else `(now, FirstSeen)`.
- `ReceivedSource` loses `DateHeader`: `{ Provider, FirstSeen }`.
- New `pub fn received_ceiling(now) -> DateTime<Utc>`: `now +
  RECEIVED_FUTURE_MARGIN`, used by `is_plausible_received` and by the
  repair so both read the same bound.

### `adapters/gmail` (`message.rs`)

- `parse` no longer reads the `Date` header for the date; `internalDate`
  is read as today (`None` when missing, not a string or unparsable).
- The `received_at_fallback` log stays, with `source = first_seen`.

### `application` (`sync/inventory.rs`)

- The repair condition becomes
  `!is_plausible_received(row.stored.received_at, now)` (matched, not
  gone, as today), with `now` from the injected clock, read once per
  pass.
- The repository call passes both bounds (below).
- Everything else is unchanged: fetch with the matched entry's provider
  id, one sync slot per fetch, `received_at_repair_failed` on error,
  repairs stopped for the pass on `Unavailable` or `Reconnect`.

### `ports` and `adapters/sqlite`

- `repair_received_at(id, received_at, floor, ceiling) -> Result<bool, RepositoryError>`:
  `UPDATE mails SET received_at = ? WHERE id = ? AND (received_at < ? OR received_at > ?)`.
  The guard keeps it idempotent; both bounds are compared in the stored
  fixed-width format (`to_db`).
- `MailProviderError`: a doc comment states that every `detail` is a
  short machine code (such as `gmail_http_503`), never mail content, an
  address or a token, because it is logged. Audit of today's adapter:
  Gmail builds only fixed codes, and Google's `reason` passes through
  `is_code` (ASCII alphanumeric and `_`, 64 characters at most). No code
  change.

## Tests

Invented data only. Expected behavior comes from this spec.

- `domain`: provider plausible wins; provider at 1970 gives `now` and
  `FirstSeen`; provider missing gives `now`; the floor and the ceiling
  are plausible, one millisecond outside is not.
- `gmail` (`tests/read.rs`): `internalDate` `"0"` with a valid, plausible
  old `Date` header (2015) gives `now` (the #151 case); missing or
  non-numeric `internalDate` with a valid `Date` gives `now`; a valid
  `internalDate` wins (header ignored). Tests that expected the header
  date are rewritten to expect `now`; tests that only covered header
  parsing (padding, comment) are removed. The log test keeps checking
  the code, `first_seen` and the absence of mail id and header value.
- `application` (inventory):
  - a matched row stored beyond the ceiling is fetched and repaired
    (replaces `future_dated_row_is_not_fetched`);
  - a row inside the margin (now plus a few hours) is not fetched;
  - `repair_received_at` answering `false` (row corrected meanwhile)
    leaves `dates_repaired` at 0;
  - a `Reconnect` fetch stops the repairs like `Unavailable` (one fetch
    for two rows, one warning);
  - a `NotFound` fetch logs and the next implausible row is still
    fetched.
- `sqlite`: a row above the ceiling is rewritten and returns `true`; a
  row at the ceiling is left and returns `false`; the existing floor
  cases stay.

## Documentation

- This spec, and a line in `2026-12-14-received-at-fallback-design.md`
  pointing here for the header and future dates.
- `README.md` (sync section, about line 341): the repair covers dates
  before 2000-01-01 or more than a day ahead.
- `server/crates/adapters/gmail/README.md` (about line 135): no header
  fallback.
- `server/crates/adapters/sqlite/README.md` (`repair_received_at`).
- The `MailProviderError` doc comment.

## Left to the builder

- Whether `received_ceiling` is a function or the bound is computed
  inline in both places, as long as one definition holds it.
- How the fake repository is made to answer `false`.
