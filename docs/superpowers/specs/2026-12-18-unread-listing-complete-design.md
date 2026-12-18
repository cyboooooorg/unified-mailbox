# Unread listing completeness

Issue #119, a follow-up of the reconciliation branch (`feat/reconcile`,
#29). It changes what a mail listing says about read state when the
provider could not tell it, and stops reconciliation from writing a
read state it does not know.

Branch `fix/unread-listing-complete`. Closes #119.

## Intent

The Gmail `listing` makes two `messages.list` calls with the same query
and limit: every id, then the same query plus `is:unread`. A listed id
absent from the unread set is reported read. The second call's
`complete` flag is dropped (`adapters/gmail/src/provider.rs`, `listing`):

```rust
let (unread, _) = self.list_ids(&unread_query, limit).await?;
```

Reconciliation writes `is_read` from the listing for every stored mail
it matches (`domain::reconcile_step`). When the unread listing is cut,
an unread mail beyond the cut is written as read. The next pass corrects
it.

Gmail lists newest first, and the unread set is a subset of every id.
With the same limit, a cut unread listing still holds every unread mail
of the all-ids listing, unless the mailbox changes between the two calls
(a mail arrives, or one turns unread) or Gmail's order is not strict.
The bug is rare, and its effect lasts one pass. The fix makes the
adapter say "unknown" instead of guessing.

## Goals

- A mail whose read state the provider could not establish is reported
  with an unknown read state, and reconciliation leaves its stored read
  state as it is.
- A mail the provider saw unread is still reported unread, even when
  the unread listing is cut.
- The port's contract says what the Outlook and IMAP adapters (#27, #28)
  must return.

## Non-goals

- Raising the unread listing's limit (for example to `LISTING_LIMIT`):
  it would cost quota on every pass of a mailbox with many unread mails,
  for a case that only a race reaches.
- Removing the race between the two calls (one call reading labels per
  mail would need a fetch per mail).
- The full-resync inventory: it already carries its own `read` flag
  (`InventoryComplete.read`).
- No change to the presence (`complete`) semantics, the "gone"
  conclusions, the locate step, the counters' meaning, the API or SSE.

## Anti-goals

- An unread mail written as read because a listing was cut.
- Losing the read updates of a cut listing for mails whose state is
  known (`cut_listing_locates_nothing_but_updates_listed` keeps
  passing).
- An unknown read state counted as a change in `reconciled.read`.

## Mailbot's behavior (reference)

From `legacy-reader`:

- `GmailProvider.list_messages` (`app/providers/gmail.py:72-77`) makes
  the same two queries with the same limit, and sets
  `is_read = id not in unread_set`. Nothing tracks whether the unread
  listing was cut.
- The worker flags a listing as truncated when `len(listed) >= limit`
  (`app/worker.py:398`). A truncated listing only stops the "gone"
  marking; read states of listed mails are still written
  (`app/worker.py:866-869`, `:872-875`).
- A mail missing from a listing never has its read state touched.
- NULL to a value is a learned state: not counted in `read`, not
  audited (`tests/test_audit_messages.py:59-62`).
- No Mailbot test pins the two-query inference or a truncated listing.

## Approaches

1. **Unknown read state per mail** (chosen): `Listed.is_read` becomes
   `Option<bool>`. Gmail reports `Some(false)` for an id in the unread
   set, `Some(true)` for one absent from a complete unread set, `None`
   for one absent from a cut unread set. `Seen.is_read` follows, and
   `reconcile_step` writes nothing for `None`. The most precise: the
   unread mails seen are still written. It follows `Inventoried.is_read`
   and the lock listing (`Some` or `None` from `complete`).
2. A second flag on the listing (`Listing.read_complete`). Smaller in
   the port, but coarser: a cut unread listing drops every read update
   of the listing, the known unread mails included. `reconcile_step`
   gains a parameter.

## Decisions

### Kept from Mailbot

- Two Gmail queries with the same limit, read state inferred from the
  unread set.
- A cut listing still writes the read states it knows.
- A missing mail's read state is never touched.
- NULL to a value is not counted in `read`.

### Changed from Mailbot

- A listed mail absent from a cut unread listing has an unknown read
  state, and reconciliation keeps the stored one. Mailbot wrote it as
  read.

### Dropped

- Nothing.

## Design

### `ports`

```rust
pub struct Listed {
    pub id: ProviderMailId,
    pub key: Option<MessageKey>,
    /// The read state, `None` when the provider could not tell it
    /// (for Gmail: absent from a cut unread listing). The caller
    /// keeps what it stored.
    pub is_read: Option<bool>,
}
```

The doc of `Listing.complete` says it covers presence only; read state
is per item.

### `gmail`

- `listing` keeps the unread listing's `complete` flag. An id in the
  unread set is `Some(false)`; an id absent from it is `Some(true)` when
  the unread listing is complete, `None` otherwise.
- Same limit for both calls; no new warning (a cut all-ids listing is
  already handled by the sync; a cut unread listing alone comes from a
  race).

### `domain`

- `Seen.is_read: Option<bool>`.
- `reconcile_step` writes `is_read` only for `Some(v)` with
  `stored.is_read != Some(v)`. `None` leaves `update.is_read` unset.
  Nothing else in the step changes.

### `application`

- `seen_of` copies `Listed.is_read` into `Seen.is_read`.
- The `read` counter is unchanged: it counts writes over a known stored
  state, and `None` writes nothing.

### Fakes and stubs

- The fake provider (`application/src/testing.rs`) keeps reporting
  `Some(m.meta.is_read.unwrap_or(false))`, and a test marks a mail's
  listed read state unknown with `set_box_read_unknown(id)`. Passing
  `meta.is_read` through would turn every fake mail without a read
  state into an unknown one and change existing tests' meaning.
- The stub in `app/src/sync.rs` and the `folder()` helper in
  `application/src/sync/reconcile.rs` take the new type.

## Tests

Expected behavior comes from #119 and the decisions above.

- `gmail` (`adapters/gmail/tests/read.rs`):
  `unread_listing_has_the_same_limit` asserts `b` is `None` (absent
  from a cut unread listing) and `a` is `Some(false)`. A complete unread
  listing still gives `Some(true)` for an absent id.
- `domain` (`reconcile_step`): `None` with a stored `Some(false)` writes
  nothing; `None` with a stored `None` writes nothing; `Some` keeps
  today's cases.
- `application` (reconciliation through the fake): a stored unread mail
  listed with an unknown read state stays unread and is not counted.
  `cut_listing_locates_nothing_but_updates_listed` and
  `unknown_read_state_is_written_not_counted` keep passing.

## Documentation

- `server/crates/adapters/gmail/README.md`: the `list` paragraph says a
  mail absent from a cut unread listing has an unknown read state.
- `README.md`: the reconciliation paragraph says a read state the
  mailbox could not tell is kept.
- Doc comments: `Listed`, `Listing.complete`, `Seen`, `reconcile_step`.
- No API change: `api/openapi.json` is not regenerated.
- Comments on #27 and #28: `Listed.is_read` may be `None`; Outlook and
  IMAP read it per mail and should report `Some`.

## Left to the builder

- Test names and where the `application` case lives (`account.rs` or
  `reconcile.rs`).
